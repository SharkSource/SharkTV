//! Vídeos dentro de arquivos compactados (zip, rar, 7z, tar e tar.gz), inteiros ou em partes.
//!
//! Vídeo costuma ser só guardado, sem compressão: aí ele toca direto do servidor, com avanço livre.
//! O que veio comprimido é aberto em sequência para um arquivo temporário, que some ao fechar.

use crate::formato::Fonte;
use crate::ftp;
use crate::player::{espaco_livre, temporario};
use crate::rede::{self, Aberta, Arquivo, Faixa, falha, passageiro, recusa};
use crate::torrent::escolher;
use crate::vaga::{Momento, Vaga};
use flate2::read::{DeflateDecoder, MultiGzDecoder};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use sevenz_rust2::{Archive, BlockDecoder, Password};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::FileExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use usenet::rar::{self, RarError, ScanError};

const PREFIXO: &str = "pacote:";
/// Mais volumes que isto não é um vídeo.
const MAXIMO_DE_PARTES: usize = 2000;
/// Quanto se lê do começo de cada parte.
const COMECO: u64 = 64 * 1024;
const LIMITE_DO_INDICE: u64 = 64 * 1024 * 1024;
/// Espaço que sobra no disco depois de descompactar.
const FOLGA: u64 = 1 << 30;

const CIFRADO: &str = "o arquivo compactado tem senha";
const ESTRAGADO: &str = "o arquivo compactado está incompleto ou estragado";

static ABERTO: Vaga<Ativo> = Vaga::nova();

pub fn eh_pacote(url: &str) -> bool {
    url.starts_with(PREFIXO)
}

pub(crate) fn permitir(urls: Vec<String>) {
    ABERTO.permitir(urls);
}

pub(crate) fn ficou(url: &str) {
    ABERTO.ficou(url);
}

pub(crate) fn situacao() -> Option<String> {
    match ABERTO.momento()? {
        Momento::Abrindo => Some("Abrindo o arquivo compactado…".into()),
        Momento::Aberto(a) => {
            let Conteudo::Extraido(x) = &a.conteudo else {
                return None;
            };
            let feito = x.trancar().0;
            (feito < a.tamanho).then(|| format!("Descompactando · {}%", feito * 100 / a.tamanho.max(1)))
        }
    }
}

/// O que o endereço `pacote:` pede.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Alvo {
    pub partes: Vec<String>,
    pub indice: Option<usize>,
    /// Trechos do nome do vídeo certo, como expressões regulares.
    pub contem: Vec<String>,
    pub nome: String,
    pub episodio: Option<(u16, u16)>,
}

impl Alvo {
    pub fn link(&self) -> Option<String> {
        let certo = !self.partes.is_empty() && self.partes.len() <= MAXIMO_DE_PARTES;
        certo
            .then(|| serde_json::to_string(self).ok())
            .flatten()
            .map(|j| PREFIXO.to_string() + &j)
    }

    fn ler(url: &str) -> Option<Self> {
        let a: Self = serde_json::from_str(url.strip_prefix(PREFIXO)?).ok()?;
        let vale = |u: &String| u.starts_with("http://") || u.starts_with("https://") || ftp::eh_ftp(u);
        (!a.partes.is_empty() && a.partes.iter().all(vale)).then_some(a)
    }

    fn escolha(&self) -> Escolha<'_> {
        let regras = self.contem.iter().filter_map(|c| expressao(c)).collect();
        Escolha { alvo: self, regras }
    }
}

/// `/algo/i`, como em JavaScript, ou a expressão sozinha.
fn expressao(t: &str) -> Option<regex::Regex> {
    let (corpo, jeito) = t.strip_prefix('/').and_then(|r| r.rsplit_once('/')).unwrap_or((t, "i"));
    regex::RegexBuilder::new(corpo)
        .case_insensitive(jeito.contains('i'))
        .size_limit(1 << 20)
        .build()
        .ok()
}

struct Escolha<'a> {
    alvo: &'a Alvo,
    regras: Vec<regex::Regex>,
}

impl Escolha<'_> {
    fn pede(&self, nome: &str) -> bool {
        self.regras.iter().any(|r| r.is_match(nome))
    }

    /// O vídeo certo entre os arquivos do pacote.
    fn qual(&self, itens: &[(String, u64)]) -> Option<usize> {
        let a = self.alvo;
        // Quem não serve perde o nome: o lugar dele na lista continua valendo.
        let filtrados: Vec<_> = itens
            .iter()
            .map(|(n, t)| (if self.pede(n) { n.clone() } else { String::new() }, *t))
            .collect();
        a.indice
            .filter(|&i| escolher(itens, Some(i), "", None) == Some(i))
            .or_else(|| escolher(&filtrados, None, "", None))
            .or_else(|| escolher(itens, None, &a.nome, a.episodio))
    }

    /// Se este é o certo sem precisar ver o resto, para o que só se lê em sequência.
    fn com_certeza(&self, i: usize, nome: &str) -> bool {
        let a = self.alvo;
        let um = [(nome.to_string(), 1)];
        if escolher(&um, None, "", None).is_none() {
            return false;
        }
        if a.indice.is_none() && self.regras.is_empty() && a.nome.is_empty() && a.episodio.is_none() {
            return !nome.to_lowercase().contains("sample");
        }
        // Um arquivo vazio, maior, só perde se este for escolhido pelo nome.
        let dois = [um[0].clone(), ("outro.mkv".to_string(), 2)];
        a.indice == Some(i) || self.pede(nome) || escolher(&dois, None, &a.nome, a.episodio) == Some(0)
    }
}

struct Parte {
    fonte: Fonte,
    tamanho: u64,
    /// Onde começa quando as partes são coladas.
    inicio: u64,
    comeco: Vec<u8>,
}

/// Um pedaço do vídeo dentro de uma parte.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Trecho {
    parte: usize,
    de: u64,
    tamanho: u64,
}

enum Conteudo {
    Direto(Arc<Vec<Trecho>>),
    Extraido(Arc<Extraido>),
}

struct Ativo {
    partes: Arc<Vec<Parte>>,
    conteudo: Conteudo,
    tamanho: u64,
    fim: Arc<AtomicBool>,
}

impl Drop for Ativo {
    fn drop(&mut self) {
        self.fim.store(true, Relaxed);
    }
}

/// Um trecho do vídeo de dentro do pacote, como uma resposta de servidor.
pub(crate) fn abrir(fonte: &Fonte, faixa: Faixa) -> io::Result<Aberta> {
    let a = ABERTO.pegar(&fonte.url, |fim| Ativo::novo(fonte, fim))?;
    let (de, ate) = faixa.unwrap_or_default();
    let ate = ate.map_or(a.tamanho, |x| (x + 1).min(a.tamanho));
    let de = de.min(ate);
    let corpo: Box<dyn Read + Send> = match &a.conteudo {
        Conteudo::Direto(t) => Box::new(Leitor::novo(Arc::clone(&a.partes), Arc::clone(t), de).take(ate - de)),
        Conteudo::Extraido(x) => Box::new(LeitorExtraido(Arc::clone(x), de).take(ate - de)),
    };
    Ok(Aberta {
        url: fonte.url.clone(),
        tamanho: Some(a.tamanho),
        parcial: true,
        corpo,
    })
}

impl Ativo {
    fn novo(fonte: &Fonte, fim: &Arc<AtomicBool>) -> io::Result<Self> {
        let alvo = Alvo::ler(&fonte.url).ok_or_else(|| recusa("o link do arquivo compactado está errado"))?;
        let partes = Arc::new(medir(fonte, &alvo.partes, fim)?);
        let mut j = Junto::novo(Arc::clone(&partes), Arc::clone(fim));
        let escolha = alvo.escolha();
        let comeco = &partes[0].comeco;
        let (conteudo, tamanho) = if comeco.starts_with(b"PK") {
            do_zip(j, &escolha)?
        } else if comeco.starts_with(b"Rar!") {
            do_rar(&partes, &escolha)?
        } else if comeco.starts_with(b"7z\xBC\xAF\x27\x1C") {
            do_sete(j, &escolha)?
        } else if comeco.starts_with(&[0x1F, 0x8B]) {
            do_tgz(j, &escolha)?
        } else {
            do_tar(&mut j, &escolha)?
        };
        Ok(Self {
            partes,
            conteudo,
            tamanho,
            fim: Arc::clone(fim),
        })
    }
}

/// O tamanho e o começo de cada parte, várias ao mesmo tempo.
fn medir(fonte: &Fonte, urls: &[String], fim: &AtomicBool) -> io::Result<Vec<Parte>> {
    let uma = |url: &String| {
        let fonte = Fonte {
            url: url.clone(),
            ..fonte.clone()
        };
        let mut r = Err(falha(ESTRAGADO));
        for espera in [0, 500, 2000] {
            thread::sleep(Duration::from_millis(espera));
            if fim.load(Relaxed) {
                break;
            }
            r = rede::abrir(&fonte, Some((0, Some(COMECO - 1)))).and_then(|a| {
                let tamanho = a
                    .tamanho
                    .ok_or_else(|| recusa("o servidor não informa o tamanho do arquivo"))?;
                let mut comeco = Vec::new();
                a.corpo.take(COMECO).read_to_end(&mut comeco)?;
                Ok((tamanho, comeco))
            });
            if r.as_ref().err().is_none_or(|e| !passageiro(e)) {
                break;
            }
        }
        r.map(|(tamanho, comeco)| Parte {
            fonte,
            tamanho,
            inicio: 0,
            comeco,
        })
    };
    let prontas: Vec<OnceLock<io::Result<Parte>>> = urls.iter().map(|_| OnceLock::new()).collect();
    let vez = AtomicUsize::new(0);
    thread::scope(|s| {
        for _ in 0..urls.len().min(8) {
            s.spawn(|| {
                loop {
                    let i = vez.fetch_add(1, Relaxed);
                    let Some(u) = urls.get(i) else { break };
                    _ = prontas[i].set(uma(u));
                }
            });
        }
    });
    let mut inicio = 0;
    prontas
        .into_iter()
        .map(|p| {
            let mut p = p.into_inner().unwrap_or_else(|| Err(falha(ESTRAGADO)))?;
            p.inicio = inicio;
            inicio += p.tamanho;
            Ok(p)
        })
        .collect()
}

/// As partes coladas em uma só.
struct Junto {
    partes: Arc<Vec<Parte>>,
    atual: Option<(usize, Arquivo)>,
    pos: u64,
    tamanho: u64,
    fim: Arc<AtomicBool>,
}

impl Junto {
    fn novo(partes: Arc<Vec<Parte>>, fim: Arc<AtomicBool>) -> Self {
        Self {
            atual: None,
            pos: 0,
            tamanho: partes.last().map_or(0, |p| p.inicio + p.tamanho),
            partes,
            fim,
        }
    }

    /// Onde começa um disco de um zip dividido.
    fn disco(&self, n: usize) -> u64 {
        self.partes.get(n).map_or(0, |p| p.inicio)
    }

    fn exato(&mut self, de: u64, quantos: u64) -> io::Result<Vec<u8>> {
        if quantos > LIMITE_DO_INDICE || de.checked_add(quantos).is_none_or(|f| f > self.tamanho) {
            return Err(recusa(ESTRAGADO));
        }
        self.pos = de;
        let mut v = vec![0; quantos as usize];
        self.read_exact(&mut v)?;
        Ok(v)
    }

    fn trechos(&self, de: u64, tamanho: u64) -> io::Result<Vec<Trecho>> {
        let ate = de
            .checked_add(tamanho)
            .filter(|a| *a <= self.tamanho)
            .ok_or_else(|| recusa(ESTRAGADO))?;
        let p = self.partes.iter().enumerate().filter_map(|(parte, p)| {
            let (a, b) = (de.max(p.inicio), ate.min(p.inicio + p.tamanho));
            (a < b).then(|| Trecho {
                parte,
                de: a - p.inicio,
                tamanho: b - a,
            })
        });
        Ok(p.collect())
    }

    fn direto(&self, de: u64, tamanho: u64) -> io::Result<(Conteudo, u64)> {
        Ok((Conteudo::Direto(Arc::new(self.trechos(de, tamanho)?)), tamanho))
    }
}

impl Read for Junto {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.fim.load(Relaxed) {
            return Err(recusa("o vídeo foi fechado"));
        }
        if self.pos >= self.tamanho || b.is_empty() {
            return Ok(0);
        }
        let i = self.partes.partition_point(|p| p.inicio + p.tamanho <= self.pos);
        let p = &self.partes[i];
        if self.atual.as_ref().is_none_or(|a| a.0 != i) {
            self.atual = Some((i, Arquivo::novo(p.fonte.clone(), p.tamanho)));
        }
        let (_, a) = self.atual.as_mut().unwrap();
        a.seek(SeekFrom::Start(self.pos - p.inicio))?;
        let n = a.read(b)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Junto {
    fn seek(&mut self, para: SeekFrom) -> io::Result<u64> {
        self.pos = match para {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.pos.saturating_add_signed(d),
            SeekFrom::End(d) => self.tamanho.saturating_add_signed(d),
        };
        Ok(self.pos)
    }
}

/// Lê o vídeo guardado, um trecho depois do outro. Quem tenta de novo é o `Arquivo` do player.
struct Leitor {
    partes: Arc<Vec<Parte>>,
    trechos: Arc<Vec<Trecho>>,
    i: usize,
    /// Quanto do trecho já foi.
    dentro: u64,
    corpo: Option<Box<dyn Read + Send>>,
}

impl Leitor {
    fn novo(partes: Arc<Vec<Parte>>, trechos: Arc<Vec<Trecho>>, mut de: u64) -> Self {
        let mut i = 0;
        while trechos.get(i).is_some_and(|t| t.tamanho <= de) {
            de -= trechos[i].tamanho;
            i += 1;
        }
        Self {
            partes,
            trechos,
            i,
            dentro: de,
            corpo: None,
        }
    }
}

impl Read for Leitor {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let Some(t) = self.trechos.get(self.i).filter(|_| !b.is_empty()) else {
            return Ok(0);
        };
        let corpo = match &mut self.corpo {
            Some(c) => c,
            vazio => {
                let (de, ate) = (t.de + self.dentro, t.de + t.tamanho);
                let a = rede::abrir(&self.partes[t.parte].fonte, Some((de, Some(ate - 1))))?;
                if !a.parcial && de > 0 {
                    return Err(recusa("o servidor não permite avançar neste arquivo"));
                }
                vazio.insert(Box::new(a.corpo.take(ate - de)))
            }
        };
        let n = corpo.read(b)?;
        if n == 0 {
            return Err(falha("a conexão caiu"));
        }
        self.dentro += n as u64;
        if self.dentro == t.tamanho {
            (self.i, self.dentro, self.corpo) = (self.i + 1, 0, None);
        }
        Ok(n)
    }
}

/// O vídeo sendo descompactado: o que já saiu pode ser lido.
struct Extraido {
    arquivo: File,
    tamanho: u64,
    /// Quanto já saiu, e o motivo se parou antes do fim.
    feito: Mutex<(u64, Option<String>)>,
    mudou: Condvar,
    fim: Arc<AtomicBool>,
}

impl Extraido {
    /// Descompacta em outra thread com `trabalho`, que entrega o vídeo a `receber`.
    fn comecar(
        tamanho: u64,
        fim: &Arc<AtomicBool>,
        trabalho: impl FnOnce(&Self) -> io::Result<()> + Send + 'static,
    ) -> io::Result<(Conteudo, u64)> {
        if tamanho.saturating_add(FOLGA) > espaco_livre(&std::env::temp_dir()) {
            return Err(recusa("falta espaço no disco para descompactar o vídeo"));
        }
        let x = Arc::new(Self {
            arquivo: temporario()?,
            tamanho,
            feito: Mutex::default(),
            mudou: Condvar::new(),
            fim: Arc::clone(fim),
        });
        let y = Arc::clone(&x);
        thread::Builder::new().name("descompactar".into()).spawn(move || {
            let r = trabalho(&y);
            let mut f = y.trancar();
            if f.0 < y.tamanho {
                f.1 = Some(r.err().map_or_else(|| ESTRAGADO.into(), |e| e.to_string()));
            }
            y.mudou.notify_all();
        })?;
        Ok((Conteudo::Extraido(x), tamanho))
    }

    fn trancar(&self) -> std::sync::MutexGuard<'_, (u64, Option<String>)> {
        self.feito.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn receber(&self, r: &mut dyn Read) -> io::Result<()> {
        let mut bloco = vec![0; 256 * 1024];
        let mut feito = 0;
        while feito < self.tamanho {
            if self.fim.load(Relaxed) {
                return Err(recusa("o vídeo foi fechado"));
            }
            let quer = (self.tamanho - feito).min(bloco.len() as u64) as usize;
            let n = r.read(&mut bloco[..quer])?;
            if n == 0 {
                return Err(recusa(ESTRAGADO));
            }
            let mut escrito = 0;
            while escrito < n {
                escrito += self.arquivo.seek_write(&bloco[escrito..n], feito + escrito as u64)?;
            }
            feito += n as u64;
            self.trancar().0 = feito;
            self.mudou.notify_all();
        }
        Ok(())
    }
}

struct LeitorExtraido(Arc<Extraido>, u64);

impl Read for LeitorExtraido {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let (x, pos) = (&self.0, self.1);
        if pos >= x.tamanho || b.is_empty() {
            return Ok(0);
        }
        let mut f = x.trancar();
        while f.0 <= pos {
            if x.fim.load(Relaxed) {
                return Err(recusa("o vídeo foi fechado"));
            }
            if let Some(e) = &f.1 {
                return Err(recusa(e));
            }
            f = x
                .mudou
                .wait_timeout(f, Duration::from_millis(200))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        let ha = (f.0 - pos).min(b.len() as u64) as usize;
        drop(f);
        let n = x.arquivo.seek_read(&mut b[..ha], pos)?;
        self.1 += n as u64;
        Ok(n)
    }
}

fn sem_video() -> io::Error {
    recusa("o arquivo compactado não tem vídeo")
}

fn n16(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 2)
        .map_or(0, |x| u16::from_le_bytes(x.try_into().unwrap()).into())
}

fn n32(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 4)
        .map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()).into())
}

fn n64(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 8).map_or(0, |x| u64::from_le_bytes(x.try_into().unwrap()))
}

struct DoZip {
    cifrado: bool,
    metodo: u64,
    comprimido: u64,
    /// Cabeçalho do arquivo, nas partes coladas.
    onde: u64,
}

fn do_zip(mut j: Junto, escolha: &Escolha) -> io::Result<(Conteudo, u64)> {
    let ruim = || recusa(ESTRAGADO);
    let cauda = j.tamanho.min(66_000);
    let base = j.tamanho - cauda;
    let fim = j.exato(base, cauda)?;
    let e = fim.windows(4).rposition(|w| w == b"PK\x05\x06").ok_or_else(ruim)?;
    let r = &fim[e..];
    let (mut disco, mut tamanho, mut onde) = (n16(r, 6), n32(r, 12), n32(r, 16));
    if onde == 0xFFFF_FFFF || tamanho == 0xFFFF_FFFF || disco == 0xFFFF {
        let l = e.checked_sub(20).map(|i| &fim[i..e]).ok_or_else(ruim)?;
        if !l.starts_with(b"PK\x06\x07") {
            return Err(ruim());
        }
        let de = j.disco(n32(l, 4) as usize).saturating_add(n64(l, 8));
        let g = j.exato(de, 56)?;
        (disco, tamanho, onde) = (n32(&g, 20), n64(&g, 40), n64(&g, 48));
    }
    let de = j.disco(disco as usize).saturating_add(onde);
    let indice = j.exato(de, tamanho)?;
    let (mut nomes, mut itens) = (Vec::new(), Vec::new());
    let mut c = &indice[..];
    while c.len() >= 46 && c.starts_with(b"PK\x01\x02") {
        let (tn, te, tc) = (n16(c, 28) as usize, n16(c, 30) as usize, n16(c, 32) as usize);
        let nome = c.get(46..46 + tn).ok_or_else(ruim)?;
        let mut extra = c.get(46 + tn..46 + tn + te).ok_or_else(ruim)?;
        let (mut inteiro, mut comprimido, mut disco, mut onde) = (n32(c, 24), n32(c, 20), n16(c, 34), n32(c, 42));
        while extra.len() >= 4 {
            let n = n16(extra, 2) as usize;
            if n16(extra, 0) == 1 {
                let mut i = 4;
                for v in [&mut inteiro, &mut comprimido, &mut onde] {
                    if *v == 0xFFFF_FFFF {
                        *v = n64(extra, i);
                        i += 8;
                    }
                }
                if disco == 0xFFFF {
                    disco = n32(extra, i);
                }
            }
            extra = extra.get(4 + n..).unwrap_or_default();
        }
        if !nome.ends_with(b"/") {
            nomes.push((String::from_utf8_lossy(nome).into_owned(), inteiro));
            itens.push(DoZip {
                cifrado: n16(c, 8) & 1 == 1,
                metodo: n16(c, 10),
                comprimido,
                onde: j.disco(disco as usize).saturating_add(onde),
            });
        }
        c = c.get(46 + tn + te + tc..).unwrap_or_default();
    }
    let i = escolha.qual(&nomes).ok_or_else(sem_video)?;
    let (x, tamanho) = (&itens[i], nomes[i].1);
    if x.cifrado {
        return Err(recusa(CIFRADO));
    }
    let l = j.exato(x.onde, 30)?;
    if !l.starts_with(b"PK\x03\x04") {
        return Err(ruim());
    }
    let dados = x.onde + 30 + n16(&l, 26) + n16(&l, 28);
    let comprimido = x.comprimido;
    match x.metodo {
        0 => j.direto(dados, tamanho),
        8 => {
            let fim = Arc::clone(&j.fim);
            Extraido::comecar(tamanho, &fim, move |x| {
                j.seek(SeekFrom::Start(dados))?;
                x.receber(&mut DeflateDecoder::new(io::BufReader::new(j.take(comprimido))))
            })
        }
        _ => Err(recusa("o vídeo foi comprimido de um jeito que o app não abre")),
    }
}

/// Um arquivo do RAR, que pode continuar em outros volumes.
struct DoRar {
    guardado: bool,
    cifrado: bool,
    trechos: Vec<Trecho>,
}

fn do_rar(partes: &Arc<Vec<Parte>>, escolha: &Escolha) -> io::Result<(Conteudo, u64)> {
    let mut volumes = Vec::new();
    for (i, p) in partes.iter().enumerate() {
        let mut a = Arquivo::novo(p.fonte.clone(), p.tamanho);
        let ler = |de, n| std::future::ready(a.ler_exato(de, n));
        // Quem lê já devolve tudo pronto, então não há o que esperar.
        let v = rar::scan(p.comeco.clone(), p.tamanho, ler)
            .now_or_never()
            .unwrap_or_else(|| Err(ScanError::Read(falha(ESTRAGADO))));
        volumes.push((
            i,
            v.map_err(|e| match e {
                ScanError::Read(e) => e,
                ScanError::Rar(RarError::Encrypted) => recusa(CIFRADO),
                ScanError::Rar(_) => recusa(ESTRAGADO),
            })?,
        ));
    }
    if volumes.iter().all(|v| v.1.number.is_some()) {
        volumes.sort_by_key(|v| v.1.number);
    }
    let (mut nomes, mut itens): (Vec<(String, u64)>, Vec<DoRar>) = Default::default();
    for (parte, v) in volumes {
        for e in v.entries {
            let t = Trecho {
                parte,
                de: e.data_offset,
                tamanho: e.packed_size,
            };
            if e.split_before {
                // Sem o começo, falta um volume anterior: este pedaço não serve.
                if let Some(i) = nomes.iter().rposition(|n| n.0 == e.name) {
                    itens[i].trechos.push(t);
                }
            } else {
                nomes.push((e.name, e.unpacked_size));
                itens.push(DoRar {
                    guardado: e.stored,
                    cifrado: e.encrypted,
                    trechos: vec![t],
                });
            }
        }
    }
    let i = escolha.qual(&nomes).ok_or_else(sem_video)?;
    let (x, tamanho) = (itens.swap_remove(i), nomes[i].1);
    if x.cifrado {
        return Err(recusa(CIFRADO));
    }
    if !x.guardado {
        return Err(recusa("o vídeo foi comprimido em RAR, que o app não descomprime"));
    }
    if x.trechos.iter().map(|t| t.tamanho).sum::<u64>() != tamanho {
        return Err(recusa("faltam partes do arquivo RAR"));
    }
    let trechos = x.trechos.into_iter().filter(|t| t.tamanho > 0).collect();
    Ok((Conteudo::Direto(Arc::new(trechos)), tamanho))
}

fn do_sete(mut j: Junto, escolha: &Escolha) -> io::Result<(Conteudo, u64)> {
    let erro = |e: sevenz_rust2::Error| match e {
        sevenz_rust2::Error::Io(e, _) if passageiro(&e) => e,
        sevenz_rust2::Error::PasswordRequired => recusa(CIFRADO),
        _ => recusa(ESTRAGADO),
    };
    let a = Archive::read(&mut j, &Password::empty()).map_err(erro)?;
    let nome = |f: &sevenz_rust2::ArchiveEntry| if f.is_directory { String::new() } else { f.name.clone() };
    let nomes: Vec<_> = a.files.iter().map(|f| (nome(f), f.size)).collect();
    let i = escolha.qual(&nomes).ok_or_else(sem_video)?;
    let tamanho = nomes[i].1;
    if a.is_file_encrypted(i) {
        return Err(recusa(CIFRADO));
    }
    let bloco = a.stream_map.file_block_index[i].ok_or_else(sem_video)?;
    let primeiro = a.stream_map.block_first_file_index[bloco];
    if let [c] = &a.blocks[bloco].coders[..]
        && c.encoder_method_id() == [0]
    {
        let fluxo = a.stream_map.block_first_pack_stream_index()[bloco];
        let de = 32 + a.pack_pos() + a.stream_map.pack_stream_offsets()[fluxo];
        let antes: u64 = a.files[primeiro..i]
            .iter()
            .filter(|f| f.has_stream)
            .map(|f| f.size)
            .sum();
        return j.direto(de + antes, tamanho);
    }
    let fim = Arc::clone(&j.fim);
    Extraido::comecar(tamanho, &fim, move |x| {
        let senha = Password::empty();
        let (mut vez, mut r) = (primeiro, Ok(()));
        BlockDecoder::new(2, bloco, &a, &senha, &mut j)
            .for_each_entries(&mut |_, dados| {
                vez += 1;
                if vez - 1 == i {
                    r = x.receber(dados);
                }
                Ok(vez <= i)
            })
            .map_err(erro)?;
        r
    })
}

/// O próximo arquivo de um tar, com a leitura parada no começo dele. `pular` avança sem ler.
fn proximo_do_tar<R: Read>(r: &mut R, pular: fn(&mut R, u64) -> io::Result<()>) -> io::Result<Option<(String, u64)>> {
    let (mut nome, mut tamanho) = (None, None);
    loop {
        let mut b = [0; 512];
        match r.read(&mut b)? {
            0 => return Ok(None),
            n => r.read_exact(&mut b[n..]).map_err(|_| recusa(ESTRAGADO))?,
        }
        if b == [0; 512] {
            return Ok(None);
        }
        // O número de conferência conta o próprio campo como espaços.
        let soma: u64 = (0..512)
            .map(|i| if (148..156).contains(&i) { 32 } else { u64::from(b[i]) })
            .sum();
        if octal(&b[148..156]) != soma {
            return Err(recusa("o formato do arquivo compactado não é conhecido"));
        }
        let texto = |x: &[u8]| String::from_utf8_lossy(x.split(|c| *c == 0).next().unwrap_or_default()).into_owned();
        let n = octal(&b[124..136]);
        let ocupa = n.checked_next_multiple_of(512).ok_or_else(|| recusa(ESTRAGADO))?;
        match b[156] {
            tipo @ (b'L' | b'x') => {
                if ocupa > 1 << 20 {
                    return Err(recusa(ESTRAGADO));
                }
                let mut v = vec![0; ocupa as usize];
                r.read_exact(&mut v)?;
                v.truncate(n as usize);
                if tipo == b'L' {
                    nome = Some(texto(&v));
                    continue;
                }
                // Cada linha é `tamanho campo=valor`.
                let mut resto = &v[..];
                while let Some(e) = resto.iter().position(|c| *c == b' ') {
                    let Some(ate) = std::str::from_utf8(&resto[..e])
                        .ok()
                        .and_then(|t| t.parse::<usize>().ok())
                    else {
                        break;
                    };
                    let Some(linha) = resto.get(e + 1..ate) else { break };
                    let linha = String::from_utf8_lossy(linha);
                    match linha.trim_end().split_once('=') {
                        Some(("path", v)) => nome = Some(v.into()),
                        Some(("size", v)) => tamanho = v.parse().ok(),
                        _ => {}
                    }
                    resto = &resto[ate..];
                }
            }
            b'0' | b'7' | 0 => {
                let nome = nome.unwrap_or_else(|| {
                    let pasta = if &b[257..262] == b"ustar" {
                        texto(&b[345..500])
                    } else {
                        String::new()
                    };
                    let n = texto(&b[..100]);
                    if pasta.is_empty() { n } else { format!("{pasta}/{n}") }
                });
                return Ok(Some((nome, tamanho.unwrap_or(n))));
            }
            _ => {
                pular(r, ocupa)?;
                (nome, tamanho) = (None, None);
            }
        }
    }
}

/// Número em octal ou, nos arquivos grandes, em binário.
fn octal(b: &[u8]) -> u64 {
    if b[0] & 0x80 != 0 {
        return b[b.len() - 8..].iter().fold(0, |n, x| n << 8 | u64::from(*x));
    }
    let digitos = b
        .iter()
        .skip_while(|c| **c == b' ')
        .take_while(|c| (b'0'..=b'7').contains(c));
    digitos.fold(0, |n, c| n << 3 | u64::from(c - b'0'))
}

fn cheio(n: u64) -> io::Result<u64> {
    n.checked_next_multiple_of(512).ok_or_else(|| recusa(ESTRAGADO))
}

fn do_tar(j: &mut Junto, escolha: &Escolha) -> io::Result<(Conteudo, u64)> {
    fn pular(j: &mut Junto, n: u64) -> io::Result<()> {
        j.pos = j.pos.saturating_add(n);
        Ok(())
    }
    let (mut nomes, mut onde) = (Vec::new(), Vec::new());
    while let Some((nome, tamanho)) = proximo_do_tar(j, pular)? {
        nomes.push((nome, tamanho));
        onde.push(j.pos);
        pular(j, cheio(tamanho)?)?;
    }
    let i = escolha.qual(&nomes).ok_or_else(sem_video)?;
    j.direto(onde[i], nomes[i].1)
}

type Gz = MultiGzDecoder<io::BufReader<Junto>>;

fn do_tgz(j: Junto, escolha: &Escolha) -> io::Result<(Conteudo, u64)> {
    fn pular(r: &mut Gz, n: u64) -> io::Result<()> {
        io::copy(&mut r.take(n), &mut io::sink()).map(|_| ())
    }
    let novo = || {
        MultiGzDecoder::new(io::BufReader::new(Junto::novo(
            Arc::clone(&j.partes),
            Arc::clone(&j.fim),
        )))
    };
    let mut r = novo();
    let mut nomes = Vec::new();
    let mut certo = None;
    // Só dá para ler em sequência: para no primeiro que com certeza é o vídeo.
    while let Some((nome, tamanho)) = proximo_do_tar(&mut r, pular)? {
        if escolha.com_certeza(nomes.len(), &nome) {
            certo = Some(tamanho);
            break;
        }
        nomes.push((nome, tamanho));
        pular(&mut r, cheio(tamanho)?)?;
    }
    if certo.is_none() {
        let i = escolha.qual(&nomes).ok_or_else(sem_video)?;
        r = novo();
        for _ in 0..i {
            let n = proximo_do_tar(&mut r, pular)?.map_or(0, |x| x.1);
            pular(&mut r, cheio(n)?)?;
        }
        certo = proximo_do_tar(&mut r, pular)?.map(|x| x.1);
    }
    let tamanho = certo.ok_or_else(sem_video)?;
    Extraido::comecar(tamanho, &j.fim, move |x| x.receber(&mut r))
}

#[cfg(test)]
mod testes {
    use super::*;
    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder};
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// Servidor de páginas mínimo, que aceita pedir um trecho.
    fn servir(arquivos: Vec<Vec<u8>>) -> Vec<String> {
        let s = TcpListener::bind("127.0.0.1:0").unwrap();
        let porta = s.local_addr().unwrap().port();
        let urls = (0..arquivos.len())
            .map(|i| format!("http://127.0.0.1:{porta}/{i}"))
            .collect();
        let arquivos = Arc::new(arquivos);
        thread::spawn(move || {
            for mut c in s.incoming().flatten() {
                let arquivos = Arc::clone(&arquivos);
                thread::spawn(move || {
                    let linhas = BufReader::new(c.try_clone().unwrap()).lines().map_while(Result::ok);
                    let linhas: Vec<String> = linhas.take_while(|l| !l.is_empty()).collect();
                    let i: usize = linhas[0].split(['/', ' ']).nth(2).unwrap().parse().unwrap();
                    let d = &arquivos[i];
                    let faixa = linhas
                        .iter()
                        .find_map(|l| l.to_lowercase().strip_prefix("range: bytes=").map(String::from));
                    let faixa = faixa.unwrap_or_else(|| "0-".into());
                    let (de, ate) = faixa.split_once('-').unwrap();
                    let de: usize = de.parse().unwrap();
                    let ate = ate.parse().map_or(d.len(), |a: usize| (a + 1).min(d.len()));
                    _ = write!(
                        c,
                        "HTTP/1.1 206 ok\r\nContent-Length: {}\r\nContent-Range: bytes {de}-{}/{}\r\nConnection: close\r\n\r\n",
                        ate - de,
                        ate - 1,
                        d.len()
                    );
                    _ = c.write_all(&d[de..ate]);
                });
            }
        });
        urls
    }

    fn video(n: u32) -> Vec<u8> {
        (0..n).map(|i| (i.wrapping_mul(2_654_435_761) >> 21) as u8).collect()
    }

    fn cortar(d: &[u8], n: usize) -> Vec<Vec<u8>> {
        d.chunks(d.len().div_ceil(n)).map(<[u8]>::to_vec).collect()
    }

    /// Abre como o player abre e confere o começo, o meio e o fim.
    fn conferir(arquivos: Vec<Vec<u8>>, alvo: Alvo, certo: &[u8], extrai: bool) {
        let alvo = Alvo {
            partes: servir(arquivos),
            ..alvo
        };
        let fim = Arc::new(AtomicBool::new(false));
        let a = Ativo::novo(&Fonte::nova(alvo.link().unwrap()), &fim).unwrap();
        assert_eq!(a.tamanho, certo.len() as u64);
        assert_eq!(matches!(a.conteudo, Conteudo::Extraido(_)), extrai);
        for de in [0, 100_001, certo.len() - 7] {
            let mut l: Box<dyn Read> = match &a.conteudo {
                Conteudo::Direto(t) => Box::new(Leitor::novo(Arc::clone(&a.partes), Arc::clone(t), de as u64)),
                Conteudo::Extraido(x) => Box::new(LeitorExtraido(Arc::clone(x), de as u64)),
            };
            let mut v = Vec::new();
            l.read_to_end(&mut v).unwrap();
            assert!(v == certo[de..], "a partir de {de}");
        }
        drop(a);
        assert!(fim.load(Relaxed));
    }

    fn erro(arquivos: Vec<Vec<u8>>) -> String {
        let alvo = Alvo {
            partes: servir(arquivos),
            ..Alvo::default()
        };
        let r = Ativo::novo(&Fonte::nova(alvo.link().unwrap()), &Arc::default());
        let e = r.err().unwrap();
        assert!(!passageiro(&e));
        e.to_string()
    }

    fn zip(arquivos: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut z, mut indice) = (Vec::new(), Vec::new());
        for (nome, dados, comprimir) in arquivos {
            let c = if *comprimir {
                let mut e = DeflateEncoder::new(Vec::new(), Compression::fast());
                e.write_all(dados).unwrap();
                e.finish().unwrap()
            } else {
                dados.to_vec()
            };
            let onde = z.len() as u32;
            let mut comum = vec![20, 0, 0, 0, if *comprimir { 8 } else { 0 }, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            comum.extend((c.len() as u32).to_le_bytes());
            comum.extend((dados.len() as u32).to_le_bytes());
            comum.extend((nome.len() as u16).to_le_bytes());
            z.extend(b"PK\x03\x04");
            z.extend(&comum);
            // Um campo a mais só aqui: o começo dos dados não sai do índice.
            z.extend([3, 0]);
            z.extend(nome.as_bytes());
            z.extend([0; 3]);
            z.extend(c);
            indice.extend(b"PK\x01\x02\x14\0");
            indice.extend(&comum);
            indice.extend([0; 12]);
            indice.extend(onde.to_le_bytes());
            indice.extend(nome.as_bytes());
        }
        let onde = z.len() as u32;
        z.extend(&indice);
        z.extend(b"PK\x05\x06\0\0\0\0\0\0\0\0");
        z.extend((indice.len() as u32).to_le_bytes());
        z.extend(onde.to_le_bytes());
        z.extend([0, 0]);
        z
    }

    fn tar(arquivos: &[(&str, &[u8])]) -> Vec<u8> {
        let mut t = Vec::new();
        let mut um = |nome: &str, tipo: u8, dados: &[u8]| {
            let mut b = [0; 512];
            let curto = &nome.as_bytes()[..nome.len().min(100)];
            b[..curto.len()].copy_from_slice(curto);
            b[124..135].copy_from_slice(format!("{:011o}", dados.len()).as_bytes());
            b[148..156].fill(b' ');
            b[156] = tipo;
            b[257..262].copy_from_slice(b"ustar");
            let soma: u32 = b.iter().map(|c| u32::from(*c)).sum();
            b[148..155].copy_from_slice(format!("{soma:06o}\0").as_bytes());
            t.extend(b);
            t.extend(dados);
            t.resize(t.len().next_multiple_of(512), 0);
        };
        um("pasta/", b'5', b"");
        for (nome, dados) in arquivos {
            if nome.len() > 100 {
                um("longo", b'L', nome.as_bytes());
            }
            um(nome, b'0', dados);
        }
        t.extend([0; 1024]);
        t
    }

    fn sete(arquivos: &[(&str, &[u8])], metodo: EncoderMethod, junto: bool) -> Vec<u8> {
        let mut w = ArchiveWriter::new(io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![metodo.into()]);
        let e = |n: &str| ArchiveEntry::new_file(n);
        if junto {
            let (nomes, dados): (Vec<_>, Vec<_>) = arquivos
                .iter()
                .map(|(n, d)| (e(n), sevenz_rust2::SourceReader::new(*d)))
                .unzip();
            w.push_archive_entries(nomes, dados).unwrap();
        } else {
            for (n, d) in arquivos {
                w.push_archive_entry(e(n), Some(*d)).unwrap();
            }
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn zip_guardado_e_comprimido_em_partes() {
        let v = video(300_000);
        let z = |c| {
            zip(&[
                ("leia.txt", b"oi", c),
                ("sample.mkv", b"nada", c),
                ("a/filme.mkv", &v, c),
            ])
        };
        conferir(vec![z(false)], Alvo::default(), &v, false);
        conferir(cortar(&z(false), 3), Alvo::default(), &v, false);
        conferir(cortar(&z(true), 3), Alvo::default(), &v, true);
        let mut com_senha = z(false);
        let i = com_senha.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
        com_senha[i + 8] = 1;
        assert_eq!(erro(vec![com_senha]), CIFRADO);
        assert_eq!(erro(vec![z(false)[..200_000].to_vec()]), ESTRAGADO);
        assert_eq!(erro(vec![zip(&[("leia.txt", b"oi", false)])]), sem_video().to_string());
    }

    #[test]
    fn sete_guardado_e_comprimido() {
        let v = video(300_000);
        let a: [(&str, &[u8]); 3] = [("leia.txt", b"oi"), ("filme.mkv", &v), ("fim.txt", b"tchau")];
        for junto in [false, true] {
            conferir(
                cortar(&sete(&a, EncoderMethod::COPY, junto), 2),
                Alvo::default(),
                &v,
                false,
            );
            conferir(
                cortar(&sete(&a, EncoderMethod::LZMA2, junto), 2),
                Alvo::default(),
                &v,
                true,
            );
        }
    }

    #[test]
    fn rar_em_volumes_fora_de_ordem() {
        let v = video(300_000);
        let volumes = usenet::fake::rar_volumes("Filme", "filme.mkv", &v, 90_000);
        let mut volumes: Vec<_> = volumes.into_iter().map(|x| x.1).collect();
        assert_eq!(volumes.len(), 4);
        conferir(volumes.clone(), Alvo::default(), &v, false);
        volumes.swap(1, 2);
        conferir(volumes.clone(), Alvo::default(), &v, false);
        volumes.remove(1);
        assert_eq!(erro(volumes), "faltam partes do arquivo RAR");
    }

    #[test]
    fn tar_solto_e_em_gzip() {
        let (v, outro) = (video(300_000), video(400_000));
        let nome = format!("{}/Serie.S01E02.mkv", "p".repeat(120));
        let t = tar(&[("leia.txt", b"oi"), ("Serie.S01E01.mkv", &outro), (&nome, &v)]);
        let mut g = GzEncoder::new(Vec::new(), Compression::fast());
        g.write_all(&t).unwrap();
        let g = g.finish().unwrap();
        let alvos = || {
            [
                Alvo {
                    episodio: Some((1, 2)),
                    ..Alvo::default()
                },
                Alvo {
                    contem: vec!["/s01e02/i".into()],
                    ..Alvo::default()
                },
                Alvo {
                    indice: Some(2),
                    ..Alvo::default()
                },
                Alvo {
                    nome: "Serie.S01E02.mkv".into(),
                    ..Alvo::default()
                },
            ]
        };
        for a in alvos() {
            conferir(cortar(&t, 2), a, &v, false);
        }
        for a in alvos() {
            conferir(cortar(&g, 2), a, &v, true);
        }
        // Sem achar o que foi pedido, fica o maior.
        let a = Alvo {
            nome: "Outra coisa.mkv".into(),
            ..Alvo::default()
        };
        conferir(vec![g], a, &outro, true);
        assert!(erro(vec![video(5000)]).contains("não é conhecido"));
    }

    #[test]
    fn so_aceita_enderecos_da_internet() {
        let l = |u: &str| {
            Alvo {
                partes: vec![u.into()],
                ..Alvo::default()
            }
            .link()
            .unwrap()
        };
        assert!(Alvo::ler(&l("https://x.com/a.zip")).is_some() && Alvo::ler(&l("ftp://x.com/a.zip")).is_some());
        assert!(Alvo::ler(&l("file:C:/a.zip")).is_none() && Alvo::ler(&l("pacote:{}")).is_none());
        assert!(Alvo::default().link().is_none());
    }
}
