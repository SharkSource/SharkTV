//! Canal ao vivo guardado em disco enquanto toca, para pausar, voltar e gravar sem abrir outra
//! conexão: muitos provedores só aceitam uma por vez.

use super::hls::ID_AUDIO;
use super::{DEFEITO, Demux, Pacote, SEGUNDO, Tempo, Trilha, fonte};
use crate::formato::Fonte;
use crate::rede::falha;
use crate::trancar;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Error};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, Weak};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW,
};
use windows::core::HSTRING;

/// Um pedaço novo começa no primeiro quadro-chave depois disto.
const PEDACO: u64 = 16 * 1024 * 1024;
const PEDACO_TEMPO: Tempo = 30 * SEGUNDO;
/// Sem disco, só o bastante para o player e a gravação andarem juntos.
const PEDACO_MEMORIA: u64 = 3 * 1024 * 1024;
const MEMORIA: u64 = 32 * 1024 * 1024;
/// O disco nunca fica com menos do que isto por causa do canal.
const SOBRA_NO_DISCO: u64 = 3 * 1024 * 1024 * 1024;
/// Quanto um servidor pode entregar adiantado; mais que isto é um arquivo, lido aos poucos.
const ADIANTADO: Tempo = 90 * SEGUNDO;
const SEM_ESPECTADOR: Tempo = 30 * SEGUNDO;

enum Corpo {
    /// Apagado pelo Windows quando o app fecha, mesmo se travar.
    Disco(File),
    Memoria(RwLock<Vec<u8>>),
}

impl Corpo {
    fn escrever(&self, b: &[u8], onde: u64) -> io::Result<()> {
        match self {
            Self::Disco(f) => {
                let mut feito = 0;
                while feito < b.len() {
                    match f.seek_write(&b[feito..], onde + feito as u64)? {
                        0 => return Err(io::ErrorKind::WriteZero.into()),
                        n => feito += n,
                    }
                }
            }
            Self::Memoria(v) => v.write().unwrap_or_else(|e| e.into_inner()).extend(b),
        }
        Ok(())
    }

    fn ler(&self, onde: u64, n: usize) -> io::Result<Vec<u8>> {
        match self {
            Self::Disco(f) => {
                let mut v = vec![0; n];
                let mut feito = 0;
                while feito < n {
                    match f.seek_read(&mut v[feito..], onde + feito as u64)? {
                        0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                        m => feito += m,
                    }
                }
                Ok(v)
            }
            Self::Memoria(v) => {
                let v = v.read().unwrap_or_else(|e| e.into_inner());
                let de = onde as usize;
                Ok(v.get(de..de + n).ok_or(io::ErrorKind::UnexpectedEof)?.to_vec())
            }
        }
    }
}

struct Marca {
    trilha: Arc<Trilha>,
    pts: Tempo,
    onde: u64,
    tamanho: u32,
    chave: bool,
}

struct Pedaco {
    corpo: Arc<Corpo>,
    marcas: Vec<Marca>,
    bytes: u64,
}

impl Pedaco {
    fn inicio(&self) -> Tempo {
        self.marcas.first().map_or(0, |m| m.pts)
    }
}

#[derive(Default)]
struct Interno {
    pedacos: VecDeque<Pedaco>,
    /// Quantos já foram descartados: o número de um pedaço é a posição mais isto.
    antes: usize,
    fim: Tempo,
    trilhas: Vec<Arc<Trilha>>,
    pedido: Option<u32>,
    /// Terminou: sem motivo, o canal acabou.
    acabou: Option<Option<String>>,
    /// Menor distância entre o que já chegou e o relógio, nesta janela de medição e na anterior.
    margem: [Option<Tempo>; 2],
    medindo: Option<Instant>,
}

pub struct Antena {
    interno: Mutex<Interno>,
    chegou: Condvar,
    comeco: Instant,
    /// Tempo a manter; zero guarda só na memória.
    guardar: AtomicI64,
    /// Folga do espectador, para a escolha da qualidade.
    folga: AtomicI64,
    espectadores: AtomicU32,
}

static ANTENAS: Mutex<Vec<(String, Weak<Antena>)>> = Mutex::new(Vec::new());
/// Endereços que alguém está abrindo agora.
static ABRINDO: (Mutex<Vec<String>>, Condvar) = (Mutex::new(Vec::new()), Condvar::new());

struct Abrindo(String);

impl Abrindo {
    /// Um de cada vez no mesmo endereço, para o segundo aproveitar a conexão do primeiro.
    fn esperar(url: &str) -> Self {
        let mut v = trancar(&ABRINDO.0);
        while v.iter().any(|u| u == url) {
            v = ABRINDO.1.wait(v).unwrap_or_else(|e| e.into_inner());
        }
        v.push(url.into());
        Self(url.into())
    }
}

impl Drop for Abrindo {
    fn drop(&mut self) {
        trancar(&ABRINDO.0).retain(|u| *u != self.0);
        ABRINDO.1.notify_all();
    }
}

/// Abre o canal, ou se junta a quem já o está recebendo. Vídeos com fim são lidos direto.
pub(super) fn sintonizar(
    fonte: &Fonte,
    altura: u32,
    guardar: Tempo,
    espectador: bool,
    parar: Arc<AtomicBool>,
) -> io::Result<Box<dyn Demux>> {
    let _vez = Abrindo::esperar(&fonte.url);
    let aberta = {
        let mut v = trancar(&ANTENAS);
        v.retain(|a| a.1.strong_count() > 0);
        v.iter()
            .filter(|a| a.0 == fonte.url)
            .filter_map(|a| a.1.upgrade())
            .find(|a| a.trancar().acabou.is_none())
    };
    if let Some(a) = aberta {
        if espectador {
            a.guardar.store(guardar, Relaxed);
        }
        return Ok(Box::new(Leitor::novo(a, espectador, parar)));
    }
    let d = fonte::abrir(fonte, altura)?;
    if d.duracao().is_some() {
        return Ok(d);
    }
    let a = Antena::ligar(d, guardar);
    trancar(&ANTENAS).push((fonte.url.clone(), Arc::downgrade(&a)));
    Ok(Box::new(Leitor::novo(a, espectador, parar)))
}

impl Antena {
    fn ligar(d: Box<dyn Demux>, guardar: Tempo) -> Arc<Self> {
        let a = Arc::new(Self {
            interno: Mutex::default(),
            chegou: Condvar::new(),
            comeco: Instant::now(),
            guardar: AtomicI64::new(guardar),
            folga: AtomicI64::new(SEM_ESPECTADOR),
            espectadores: AtomicU32::new(0),
        });
        let fraca = Arc::downgrade(&a);
        let r = thread::Builder::new()
            .name("antena".into())
            .stack_size(super::PILHA)
            .spawn(move || {
                // Quem espera por esta thread precisa saber que ela não vem mais.
                if catch_unwind(AssertUnwindSafe(|| receber(&fraca, d))).is_err()
                    && let Some(a) = fraca.upgrade()
                {
                    a.terminar(Some(DEFEITO.into()));
                }
            });
        if let Err(e) = r {
            a.terminar(Some(e.to_string()));
        }
        a
    }

    fn trancar(&self) -> MutexGuard<'_, Interno> {
        trancar(&self.interno)
    }

    fn relogio(&self) -> Tempo {
        (self.comeco.elapsed().as_nanos() / 100) as Tempo
    }

    /// O mais antigo que dá para rever e o ponto "ao vivo", onde a rede não falta.
    pub fn janela(&self) -> Option<(Tempo, Tempo)> {
        let agora = self.relogio();
        let i = self.trancar();
        let inicio = i.pedacos.front().filter(|p| !p.marcas.is_empty())?.inicio();
        let margem = i.margem.iter().flatten().min()?;
        let vivo = (agora + margem - SEGUNDO).min(i.fim - SEGUNDO / 2);
        Some((inicio, vivo.max(inicio)))
    }

    fn guardar_pacote(&self, p: Pacote, trilhas: Option<Vec<Arc<Trilha>>>) {
        let agora = self.relogio();
        let mut i = self.trancar();
        if let Some(t) = trilhas {
            i.trilhas = t;
        }
        let video = p.trilha.codec.eh_video();
        let com_video = video || i.trilhas.iter().any(|t| t.codec.eh_video());
        if i.pedacos.is_empty() {
            // Sem um quadro-chave no começo, o que vier antes não serve para nada.
            if com_video && !(video && p.chave) {
                return;
            }
        } else {
            i.medir(agora);
        }
        let em_disco = self.guardar.load(Relaxed) > 0;
        let (pedaco, limite) = if em_disco {
            (PEDACO, u64::MAX)
        } else {
            (PEDACO_MEMORIA, MEMORIA)
        };
        let novo = i.pedacos.back().is_none_or(|u| {
            (p.chave && (video || !com_video)) && (u.bytes >= pedaco || p.pts - u.inicio() >= PEDACO_TEMPO)
        });
        let sobra = novo && em_disco && espaco_livre(&std::env::temp_dir()) < SOBRA_NO_DISCO;
        if novo {
            let corpo = if em_disco && !sobra {
                temporario().map_or_else(|_| Corpo::Memoria(RwLock::default()), Corpo::Disco)
            } else {
                Corpo::Memoria(RwLock::default())
            };
            i.pedacos.push_back(Pedaco {
                corpo: Arc::new(corpo),
                marcas: Vec::new(),
                bytes: 0,
            });
        }
        let u = i.pedacos.back_mut().expect("há um pedaço aberto");
        if u.corpo.escrever(&p.dados, u.bytes).is_err() {
            // Disco cheio: segue na memória, a partir do próximo quadro-chave.
            u.bytes = u64::MAX / 2;
            return;
        }
        let tamanho = p.dados.len() as u64;
        u.marcas.push(Marca {
            trilha: p.trilha,
            pts: p.pts,
            onde: u.bytes,
            tamanho: tamanho as u32,
            chave: p.chave,
        });
        u.bytes += tamanho;
        i.fim = i.fim.max(p.pts);
        if novo {
            let guardar = self.guardar.load(Relaxed);
            loop {
                let na_memoria: u64 = i
                    .pedacos
                    .iter()
                    .filter(|p| matches!(*p.corpo, Corpo::Memoria(_)))
                    .map(|p| p.bytes.min(MEMORIA))
                    .sum();
                let velho = em_disco && i.pedacos.get(1).is_some_and(|s| i.fim - s.inicio() > guardar);
                if i.pedacos.len() < 3 || !(velho || na_memoria > limite.min(MEMORIA) || sobra) {
                    break;
                }
                i.pedacos.pop_front();
                i.antes += 1;
            }
        }
        drop(i);
        self.chegou.notify_all();
    }

    fn terminar(&self, motivo: Option<String>) {
        self.trancar().acabou = Some(motivo);
        self.chegou.notify_all();
    }
}

impl Interno {
    /// Antes de cada chegada, quanto havia além do relógio: tocar nesse ponto nunca espera a rede.
    fn medir(&mut self, agora: Tempo) {
        let d = self.fim - agora;
        if self.medindo.is_none_or(|m| m.elapsed() > Duration::from_secs(30)) {
            self.medindo = Some(Instant::now());
            self.margem = [Some(d), self.margem[0]];
        }
        self.margem[0] = self.margem[0].map(|m| m.min(d));
    }
}

fn receber(fraca: &Weak<Antena>, mut d: Box<dyn Demux>) {
    let mut ultima: [Option<Arc<Trilha>>; 2] = [None, None];
    let mut primeiro = None;
    let comeco = Instant::now();
    loop {
        // Ninguém mais assiste nem grava.
        let Some(a) = fraca.upgrade() else { return };
        let pedido = a.trancar().pedido.take();
        if let Some(id) = pedido {
            d.escolher_audio(id);
        }
        d.folga(a.folga.load(Relaxed));
        drop(a);
        let lido = d.proximo();
        d.reler();
        let Some(a) = fraca.upgrade() else { return };
        match lido {
            Ok(Some(p)) => {
                let pts = p.pts;
                let u = &mut ultima[usize::from(!p.trilha.codec.eh_video())];
                let nova = u.as_ref().is_none_or(|t| !Arc::ptr_eq(t, &p.trilha));
                if nova {
                    *u = Some(Arc::clone(&p.trilha));
                }
                a.guardar_pacote(p, nova.then(|| d.trilhas()));
                drop(a);
                // Um arquivo sem tamanho informado não deve ser baixado de uma vez.
                let zero = *primeiro.get_or_insert(pts);
                while pts - zero - (comeco.elapsed().as_nanos() / 100) as Tempo > ADIANTADO && fraca.strong_count() > 0
                {
                    thread::sleep(Duration::from_millis(200));
                }
            }
            Ok(None) => return a.terminar(None),
            Err(e) => return a.terminar(Some(e.to_string())),
        }
    }
}

fn temporario() -> io::Result<File> {
    static NUMERO: AtomicU64 = AtomicU64::new(0);
    let pasta = std::env::temp_dir().join("SharkTV");
    fs::create_dir_all(&pasta)?;
    let n = NUMERO.fetch_add(1, Relaxed);
    File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(pasta.join(format!("canal-{}-{n}.tmp", std::process::id())))
}

pub(super) fn espaco_livre(pasta: &Path) -> u64 {
    let pasta = HSTRING::from(pasta.as_os_str());
    let mut livre = 0;
    // SAFETY: o texto e o número vivem durante a chamada.
    match unsafe { GetDiskFreeSpaceExW(&pasta, Some(&mut livre), None, None) } {
        Ok(()) => livre,
        Err(_) => u64::MAX,
    }
}

/// Um ponto de leitura na antena.
struct Leitor {
    antena: Arc<Antena>,
    espectador: bool,
    parar: Arc<AtomicBool>,
    /// Pedaço e quadro.
    onde: (usize, usize),
    /// O pedaço que estava sendo lido foi descartado.
    ficou: bool,
}

impl Leitor {
    fn novo(antena: Arc<Antena>, espectador: bool, parar: Arc<AtomicBool>) -> Self {
        if espectador {
            antena.espectadores.fetch_add(1, Relaxed);
        }
        let vivo = antena.janela().map(|j| j.1);
        let primeiro = antena.trancar().antes;
        let mut l = Self {
            onde: (primeiro, 0),
            antena,
            espectador,
            parar,
            ficou: false,
        };
        if let Some(t) = vivo {
            l.ir(t);
        }
        l
    }

    /// Para no quadro-chave anterior a `t`.
    fn ir(&mut self, t: Tempo) {
        let i = self.antena.trancar();
        let com_video = i.trilhas.iter().any(|x| x.codec.eh_video());
        let p = i.pedacos.partition_point(|p| p.inicio() <= t).saturating_sub(1);
        let q = i.pedacos.get(p).map_or(0, |p| {
            p.marcas
                .iter()
                .enumerate()
                .filter(|(_, m)| m.chave && m.trilha.codec.eh_video() == com_video)
                .take_while(|(_, m)| m.pts <= t)
                .last()
                .map_or(0, |x| x.0)
        });
        self.onde = (i.antes + p, q);
        self.ficou = false;
    }
}

impl Drop for Leitor {
    fn drop(&mut self) {
        if self.espectador && self.antena.espectadores.fetch_sub(1, Relaxed) == 1 {
            self.antena.folga.store(SEM_ESPECTADOR, Relaxed);
        }
    }
}

impl Demux for Leitor {
    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        self.antena.trancar().trilhas.clone()
    }

    fn proximo(&mut self) -> io::Result<Option<Pacote>> {
        let mut i = self.antena.trancar();
        loop {
            if self.parar.load(Relaxed) {
                return Err(Error::from(io::ErrorKind::Interrupted));
            }
            let Some(p) = self.onde.0.checked_sub(i.antes) else {
                self.ficou = true;
                self.onde = (i.antes, 0);
                continue;
            };
            if let Some(m) = i.pedacos.get(p).and_then(|p| p.marcas.get(self.onde.1)) {
                let (trilha, pts, chave) = (Arc::clone(&m.trilha), m.pts, m.chave);
                let (corpo, onde, n) = (Arc::clone(&i.pedacos[p].corpo), m.onde, m.tamanho as usize);
                drop(i);
                self.onde.1 += 1;
                let dados = corpo.ler(onde, n)?;
                return Ok(Some(Pacote {
                    trilha,
                    pts,
                    chave,
                    dados,
                }));
            }
            if p + 1 < i.pedacos.len() {
                self.onde = (self.onde.0 + 1, 0);
                continue;
            }
            match &i.acabou {
                Some(None) => return Ok(None),
                Some(Some(e)) => return Err(falha(e)),
                None => {}
            }
            i = self
                .antena
                .chegou
                .wait_timeout(i, Duration::from_millis(500))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn buscar(&mut self, t: Tempo) -> io::Result<bool> {
        self.ir(t);
        Ok(true)
    }

    fn folga(&mut self, t: Tempo) {
        if !self.espectador {
            return;
        }
        let i = self.antena.trancar();
        let lido = self
            .onde
            .0
            .checked_sub(i.antes)
            .and_then(|p| i.pedacos.get(p))
            .and_then(|p| p.marcas.get(self.onde.1).or(p.marcas.last()))
            .map_or(i.fim, |m| m.pts);
        let na_antena = i.fim - lido;
        drop(i);
        self.antena.folga.store(t + na_antena, Relaxed);
    }

    fn reler(&mut self) -> bool {
        std::mem::take(&mut self.ficou)
    }

    fn escolher_audio(&mut self, id: u32) {
        // No mesmo fluxo, todos os sons já vêm e ficam guardados.
        if id >= ID_AUDIO {
            self.antena.trancar().pedido = Some(id);
        }
    }

    fn antena(&self) -> Option<Arc<Antena>> {
        Some(Arc::clone(&self.antena))
    }
}

#[cfg(test)]
mod testes {
    use super::super::Codec;
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    struct Falso(Receiver<Pacote>, Vec<Arc<Trilha>>);

    impl Demux for Falso {
        fn trilhas(&self) -> Vec<Arc<Trilha>> {
            self.1.clone()
        }
        fn proximo(&mut self) -> io::Result<Option<Pacote>> {
            Ok(self.0.recv().ok())
        }
    }

    fn canal(guardar: Tempo, segundos: i64, tamanho: usize) -> (Arc<Antena>, Vec<Arc<Trilha>>) {
        let t = vec![
            Arc::new(Trilha::nova(1, Codec::H264)),
            Arc::new(Trilha::nova(2, Codec::Aac)),
        ];
        let (envia, recebe) = channel();
        let a = Antena::ligar(Box::new(Falso(recebe, t.clone())), guardar);
        for n in -3..segundos * 10 {
            for (i, trilha) in t.iter().enumerate() {
                let pts = n * SEGUNDO / 10;
                _ = envia.send(Pacote {
                    trilha: Arc::clone(trilha),
                    pts,
                    chave: i == 1 || n % 20 == 0,
                    dados: vec![(n % 251) as u8; if i == 0 { tamanho } else { 10 }],
                });
            }
        }
        drop(envia);
        let ate = Instant::now();
        while a.trancar().acabou.is_none() && ate.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(5));
        }
        (a, t)
    }

    fn leitor(a: &Arc<Antena>) -> Leitor {
        Leitor::novo(Arc::clone(a), true, Arc::default())
    }

    #[test]
    fn volta_no_que_ja_passou() {
        let (a, _) = canal(20 * 60 * SEGUNDO, 80, 200);
        let mut l = leitor(&a);
        l.ir(0);
        let p = l.proximo().unwrap().unwrap();
        // O que veio antes do primeiro quadro-chave não foi guardado.
        assert_eq!((p.pts, p.chave, p.trilha.codec), (0, true, Codec::H264));
        assert!(l.buscar(47 * SEGUNDO).unwrap());
        let p = l.proximo().unwrap().unwrap();
        assert_eq!((p.pts, p.dados.len()), (46 * SEGUNDO, 200));
        assert_eq!(p.dados[0], (460 % 251) as u8);
        let mut n = 1;
        while l.proximo().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, (80 - 46) * 20);
        let (inicio, vivo) = a.janela().unwrap();
        assert!(inicio == 0 && vivo <= 80 * SEGUNDO);
        assert!(a.trancar().pedacos.len() >= 3);
    }

    #[test]
    fn descarta_o_mais_antigo() {
        // Só na memória, com limite de tamanho.
        let (a, _) = canal(0, 60, 200 * 1024);
        {
            let i = a.trancar();
            let bytes: u64 = i.pedacos.iter().map(|p| p.bytes).sum();
            assert!(
                i.antes > 0 && bytes < MEMORIA + 2 * PEDACO_MEMORIA + 5 * 1024 * 1024,
                "{bytes}"
            );
        }
        let inicio = a.janela().unwrap().0;
        assert!(inicio > 0);
        // Quem estava em um pedaço descartado é avisado e segue do mais antigo que sobrou.
        let mut l = leitor(&a);
        l.onde = (0, 3);
        assert_eq!(l.proximo().unwrap().unwrap().pts, inicio);
        assert!(l.reler() && !l.reler());

        // Em disco, com limite de tempo.
        let (a, _) = canal(25 * SEGUNDO, 88, 100);
        let (inicio, _) = a.janela().unwrap();
        assert!((20 * SEGUNDO..=60 * SEGUNDO).contains(&inicio), "{inicio}");
    }

    #[test]
    fn leitor_quebrado_vira_erro() {
        struct Quebra;
        impl Demux for Quebra {
            fn trilhas(&self) -> Vec<Arc<Trilha>> {
                Vec::new()
            }
            fn proximo(&mut self) -> io::Result<Option<Pacote>> {
                panic!("de propósito")
            }
        }
        let e = leitor(&Antena::ligar(Box::new(Quebra), 0)).proximo().err().unwrap();
        assert_eq!(e.to_string(), DEFEITO);
    }

    #[test]
    fn parar_solta_quem_espera() {
        let (envia, recebe) = channel();
        let a = Antena::ligar(Box::new(Falso(recebe, Vec::new())), 0);
        let mut l = leitor(&a);
        l.parar.store(true, Relaxed);
        assert_eq!(l.proximo().unwrap_err().kind(), io::ErrorKind::Interrupted);
        let fraca = Arc::downgrade(&a);
        drop((a, l));
        assert!(fraca.upgrade().is_none());
        drop(envia);
    }
}
