//! Vídeos por torrent, só enquanto estão abertos.
//!
//! A sessão nasce quando o player abre o link e acaba com ele: os arquivos vão para uma pasta
//! temporária, apagada em seguida. O app não aceita conexões de fora e limita o que envia.

use crate::legendas::eh_do_episodio;
use crate::player::espaco_livre;
use crate::rede::{Aberta, Faixa, falha, recusa};
use librqbit::api::TorrentIdOrHash;
use librqbit::dht::Id20;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ManagedTorrent, Session, SessionOptions,
};
use std::fs;
use std::io::{self, Read, SeekFrom};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// O maior vídeo aceito, em GB, porque ele inteiro cabe na pasta temporária. O usuário pode mudar.
pub const MAXIMO: u32 = 10;
static MAXIMO_ATUAL: AtomicU32 = AtomicU32::new(MAXIMO);

pub fn definir_maximo(gb: u32) {
    MAXIMO_ATUAL.store(gb, Relaxed);
}

/// Em bytes.
pub fn maximo() -> u64 {
    u64::from(MAXIMO_ATUAL.load(Relaxed)) * 1_000_000_000
}

/// O que sobra livre no disco.
const SOBRA: u64 = 2_000_000_000;
/// Bytes por segundo enviados aos outros.
const ENVIO: u32 = 200_000;
/// Para descobrir quem tem o vídeo e o que há no torrent.
const PROCURA: Duration = Duration::from_secs(30);
/// Sem receber nada: antes do primeiro byte é um torrent parado, depois pode ser a rede.
const PARADO: Duration = Duration::from_secs(30);
const PARADO_DEPOIS: Duration = Duration::from_secs(60);
const PEDACO: usize = 64 * 1024;
const PREFIXO: &str = "torrent-";

pub fn eh_torrent(url: &str) -> bool {
    url.starts_with("magnet:")
}

/// O link com o que o addon informou: qual arquivo, o nome dele e quem ajuda a achar os outros.
pub fn link(
    codigo: &str,
    arquivo: Option<u64>,
    nome: &str,
    episodio: Option<(u16, u16)>,
    ajudantes: &[&str],
) -> Option<String> {
    let codigo = codigo.trim().to_ascii_lowercase();
    if codigo.len() != 40 || !codigo.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut l = format!("magnet:?xt=urn:btih:{codigo}");
    if let Some(n) = arquivo {
        l += &format!("&so={n}");
    }
    if let Some((t, n)) = episodio {
        l += &format!("&x.ep={t}x{n}");
    }
    if !nome.is_empty() {
        l += &format!("&dn={}", crate::notas::codificar(nome));
    }
    for a in ajudantes.iter().take(20) {
        if ["udp://", "http://", "https://"].iter().any(|p| a.starts_with(p)) {
            l += &format!("&tr={}", crate::notas::codificar(a));
        }
    }
    Some(l)
}

/// O que o link pede.
#[derive(Debug, Default, PartialEq, Eq)]
struct Alvo {
    codigo: String,
    arquivo: Option<usize>,
    nome: String,
    episodio: Option<(u16, u16)>,
    ajudantes: Vec<String>,
}

pub(crate) fn decodificar(t: &str) -> String {
    let b = t.as_bytes();
    let (mut v, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let par = b.get(i + 1..i + 3).and_then(|p| std::str::from_utf8(p).ok());
        match par.and_then(|p| u8::from_str_radix(p, 16).ok()) {
            Some(n) if b[i] == b'%' => {
                v.push(n);
                i += 3;
            }
            _ => {
                v.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&v).into_owned()
}

impl Alvo {
    fn ler(url: &str) -> Option<Self> {
        let mut a = Self::default();
        for (n, v) in url
            .strip_prefix("magnet:?")?
            .split('&')
            .filter_map(|p| p.split_once('='))
        {
            match n {
                "xt" => a.codigo = v.strip_prefix("urn:btih:")?.to_string(),
                "so" => a.arquivo = v.parse().ok(),
                "x.ep" => {
                    a.episodio = v
                        .split_once('x')
                        .and_then(|(t, n)| Some((t.parse().ok()?, n.parse().ok()?)));
                }
                "dn" => a.nome = decodificar(v),
                "tr" => a.ajudantes.push(decodificar(v)),
                _ => {}
            }
        }
        (!a.codigo.is_empty()).then_some(a)
    }

    fn escolher(&self, arquivos: &[(String, u64)]) -> Option<usize> {
        escolher(arquivos, self.arquivo, &self.nome, self.episodio)
    }
}

/// O vídeo certo entre os arquivos de um torrent ou pacote; sem indicação, o maior.
pub(crate) fn escolher(
    arquivos: &[(String, u64)],
    indice: Option<usize>,
    nome: &str,
    episodio: Option<(u16, u16)>,
) -> Option<usize> {
    {
        let video = |i: &usize| {
            let nome = arquivos[*i].0.to_lowercase();
            [".mkv", ".mp4", ".m4v", ".mov", ".webm", ".ts", ".m2ts", ".avi"]
                .iter()
                .any(|e| nome.ends_with(e))
        };
        let final_ = |n: &str| n.rsplit(['/', '\\']).next().unwrap_or(n).to_lowercase();
        let quer = final_(nome);
        let videos = || (0..arquivos.len()).filter(video);
        indice
            .filter(|i| *i < arquivos.len())
            .filter(video)
            .or_else(|| videos().find(|&i| !quer.is_empty() && final_(&arquivos[i].0) == quer))
            .or_else(|| {
                let (t, n) = episodio?;
                videos().find(|&i| eh_do_episodio(&arquivos[i].0.to_lowercase(), t, n))
            })
            .or_else(|| videos().max_by_key(|&i| arquivos[i].1))
    }
}

/// Um torrent aberto. Ao sair de cena, fecha tudo e apaga a pasta.
struct Ativo {
    url: String,
    tarefas: Option<Runtime>,
    sessao: Arc<Session>,
    torrent: Arc<ManagedTorrent>,
    arquivo: usize,
    tamanho: u64,
    pasta: PathBuf,
    fim: CancellationToken,
    /// Já chegou algum byte do vídeo.
    chegou: Arc<AtomicBool>,
}

#[derive(Default)]
struct Controle {
    /// Só estes podem ser abertos: os do vídeo que está no player.
    permitidos: Vec<String>,
    abrindo: Option<CancellationToken>,
    ativo: Option<Arc<Ativo>>,
}

static CONTROLE: Mutex<Controle> = Mutex::new(Controle {
    permitidos: Vec::new(),
    abrindo: None,
    ativo: None,
});
/// Um torrent de cada vez.
static ABRINDO: Mutex<()> = Mutex::new(());
/// Pastas ainda sendo apagadas.
static APAGANDO: AtomicU32 = AtomicU32::new(0);

fn controle() -> MutexGuard<'static, Controle> {
    CONTROLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Diz o que o player pode abrir a partir de agora; o que ficou de fora é fechado e apagado.
pub(crate) fn permitir(urls: Vec<String>) {
    let mut c = controle();
    c.permitidos = urls;
    if let Some(t) = c.abrindo.take() {
        t.cancel();
    }
    if c.ativo.as_ref().is_some_and(|a| !c.permitidos.contains(&a.url)) {
        c.ativo = None;
    }
}

/// O player ficou com esta fonte: um torrent que era outra tentativa não serve mais.
pub(crate) fn ficou(url: &str) {
    let mut c = controle();
    if c.ativo.as_ref().is_some_and(|a| a.url != url) {
        c.ativo = None;
    }
}

/// Fecha o que houver e espera um pouco a pasta ser apagada. Para quando o app encerra.
pub fn encerrar() {
    crate::rede::permitir(&[]);
    let comeco = Instant::now();
    while APAGANDO.load(Relaxed) > 0 && comeco.elapsed() < Duration::from_secs(4) {
        thread::sleep(Duration::from_millis(30));
    }
}

/// O que dizer enquanto o vídeo não aparece.
pub fn situacao() -> Option<String> {
    let c = controle();
    if c.abrindo.is_some() {
        return Some("Procurando quem tem o vídeo…".into());
    }
    let v = c.ativo.as_ref()?.torrent.stats().live?;
    let n = v.snapshot.peer_stats.live;
    let quantos = if n == 1 {
        "1 conexão".into()
    } else {
        format!("{n} conexões")
    };
    let mb = format!("{:.1} MB/s", v.download_speed.mbps * 1.048_576).replace('.', ",");
    Some(format!("{quantos} · {mb}"))
}

/// Um trecho do vídeo do torrent, como uma resposta de servidor.
pub(crate) fn abrir(url: &str, faixa: Faixa) -> io::Result<Aberta> {
    let a = ativo(url)?;
    let (de, ate) = faixa.unwrap_or_default();
    let ate = ate.map_or(a.tamanho, |x| (x + 1).min(a.tamanho));
    Ok(Aberta {
        url: url.into(),
        tamanho: Some(a.tamanho),
        parcial: true,
        corpo: Box::new(a.ler(de.min(ate), ate)?),
    })
}

fn ativo(url: &str) -> io::Result<Arc<Ativo>> {
    let _um = ABRINDO.lock().unwrap_or_else(|e| e.into_inner());
    let fim = CancellationToken::new();
    {
        let mut c = controle();
        if !c.permitidos.iter().any(|p| p == url) {
            return Err(recusa("o vídeo foi fechado"));
        }
        if let Some(a) = c.ativo.as_ref().filter(|a| a.url == url) {
            return Ok(Arc::clone(a));
        }
        c.ativo = None;
        c.abrindo = Some(fim.clone());
    }
    let r = Ativo::novo(url, fim.clone());
    let mut c = controle();
    if fim.is_cancelled() {
        // Quem cancelou já tirou a marca, que pode ser de outro.
        return Err(recusa("o vídeo foi fechado"));
    }
    c.abrindo = None;
    let a = Arc::new(r?);
    c.ativo = Some(Arc::clone(&a));
    Ok(a)
}

fn pasta_nova() -> PathBuf {
    static NUMERO: AtomicU32 = AtomicU32::new(0);
    let n = NUMERO.fetch_add(1, Relaxed);
    raiz().join(format!("{PREFIXO}{}-{n}", std::process::id()))
}

fn raiz() -> PathBuf {
    std::env::temp_dir().join("SharkTV")
}

/// Apaga o que sobrou de quando o app não fechou direito.
pub fn limpar() {
    let Ok(v) = fs::read_dir(raiz()) else { return };
    for p in v.flatten().map(|e| e.path()) {
        let nome = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let dono = nome
            .strip_prefix(PREFIXO)
            .and_then(|n| n.split('-').next()?.parse().ok());
        if dono.is_some_and(|d| !vivo(d)) {
            _ = fs::remove_dir_all(p);
        }
    }
}

fn vivo(processo: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: a alça aberta é fechada logo em seguida.
    unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, processo)
            .map(|h| _ = CloseHandle(h))
            .is_ok()
    }
}

impl Ativo {
    fn novo(url: &str, fim: CancellationToken) -> io::Result<Self> {
        let alvo = Alvo::ler(url).ok_or_else(|| recusa("o link do torrent está errado"))?;
        let tarefas = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("torrent")
            .enable_all()
            .build()?;
        let pasta = pasta_nova();
        // A thread do player tem pouca pilha; o trabalho todo fica nas do torrent.
        let (p, f) = (pasta.clone(), fim.clone());
        let tarefa = tarefas.spawn(async move {
            tokio::select! {
                () = f.cancelled() => Err(recusa("o vídeo foi fechado")),
                r = comecar(alvo, p, f.clone()) => r,
            }
        });
        let r = tarefas
            .block_on(tarefa)
            .unwrap_or_else(|_| Err(recusa("o torrent não pôde ser aberto")));
        match r {
            Ok((sessao, torrent, arquivo, tamanho)) => Ok(Self {
                url: url.into(),
                tarefas: Some(tarefas),
                sessao,
                torrent,
                arquivo,
                tamanho,
                pasta,
                fim,
                chegou: Arc::default(),
            }),
            Err(e) => {
                fim.cancel();
                apagar(tarefas, None, pasta);
                Err(e)
            }
        }
    }

    fn ler(&self, de: u64, ate: u64) -> io::Result<Leitor> {
        let (enviar, chega) = mpsc::channel::<io::Result<Vec<u8>>>(4);
        let (torrent, arquivo, chegou) = (Arc::clone(&self.torrent), self.arquivo, Arc::clone(&self.chegou));
        let Some(tarefas) = &self.tarefas else {
            return Err(recusa("o vídeo foi fechado"));
        };
        tarefas.spawn(async move {
            let ler = async {
                let mut f = torrent.stream(arquivo).await.map_err(falha)?;
                f.seek(SeekFrom::Start(de)).await?;
                let mut falta = ate - de;
                while falta > 0 {
                    let mut v = vec![0; PEDACO.min(falta as usize)];
                    let ja = chegou.load(Relaxed);
                    let prazo = if ja { PARADO_DEPOIS } else { PARADO };
                    let n = match tokio::time::timeout(prazo, f.read(&mut v)).await {
                        Ok(n) => n?,
                        Err(_) if ja => return Err(falha("ninguém está enviando o vídeo agora")),
                        Err(_) => return Err(recusa("ninguém está enviando este vídeo agora")),
                    };
                    if n == 0 {
                        break;
                    }
                    chegou.store(true, Relaxed);
                    v.truncate(n);
                    falta -= n as u64;
                    if enviar.send(Ok(v)).await.is_err() {
                        break;
                    }
                }
                Ok(())
            };
            // Sem ninguém lendo, o trecho deixa de ter prioridade na mesma hora.
            let r = tokio::select! {
                r = ler => r,
                () = enviar.closed() => Ok(()),
            };
            if let Err(e) = r {
                _ = enviar.send(Err(e)).await;
            }
        });
        Ok(Leitor {
            chega,
            atual: Vec::new(),
            lido: 0,
        })
    }
}

type Comecado = (Arc<Session>, Arc<ManagedTorrent>, usize, u64);

async fn comecar(alvo: Alvo, pasta: PathBuf, fim: CancellationToken) -> io::Result<Comecado> {
    let nao_abriu = |_| recusa("o torrent não pôde ser aberto");
    fs::create_dir_all(&pasta)?;
    let opcoes = SessionOptions {
        // Sem guardar em disco quem foi encontrado na rede.
        dht: Some(DhtSessionConfig {
            persistence: None,
            ..DhtSessionConfig::default()
        }),
        listen: None,
        disable_local_service_discovery: true,
        cancellation_token: Some(fim),
        runtime_worker_threads: Some(16),
        ratelimits: LimitsConfig {
            upload_bps: NonZeroU32::new(ENVIO),
            download_bps: None,
        },
        ..SessionOptions::default()
    };
    let sessao = Session::new_with_opts(pasta.clone(), opcoes).await.map_err(nao_abriu)?;
    let codigo = Id20::from_str(&alvo.codigo).map_err(nao_abriu)?;
    let ajudantes: String = alvo
        .ajudantes
        .iter()
        .map(|a| format!("&tr={}", crate::notas::codificar(a)))
        .collect();
    let link = format!("magnet:?xt=urn:btih:{}{ajudantes}", codigo.as_string());
    // Primeiro só a lista de arquivos, para baixar apenas o vídeo.
    let ver = AddTorrentOptions {
        list_only: true,
        ..AddTorrentOptions::default()
    };
    let r = tokio::time::timeout(PROCURA, sessao.add_torrent(AddTorrent::from_url(link), Some(ver)))
        .await
        .map_err(|_| recusa("ninguém com este vídeo foi encontrado agora"))?;
    let AddTorrentResponse::ListOnly(r) = r.map_err(nao_abriu)? else {
        return Err(recusa("o torrent não pôde ser aberto"));
    };
    let arquivos: Vec<(String, u64)> = r
        .info
        .iter_file_details()
        .map(|d| (d.filename.to_pathbuf().to_string_lossy().into_owned(), d.len))
        .collect();
    let i = alvo
        .escolher(&arquivos)
        .ok_or_else(|| recusa("este torrent não tem um vídeo que o SharkTV abra"))?;
    let tamanho = arquivos[i].1;
    let gb = |b: u64| format!("{:.1} GB", b as f64 / 1e9).replace('.', ",");
    if tamanho > maximo() {
        return Err(recusa(&format!(
            "o vídeo tem {}, e o limite para torrents, em Ajustes, é de {}",
            gb(tamanho),
            gb(maximo())
        )));
    }
    if espaco_livre(&pasta) < tamanho + SOBRA {
        return Err(recusa(&format!(
            "falta espaço no disco para os {} do vídeo",
            gb(tamanho)
        )));
    }
    let baixar = AddTorrentOptions {
        only_files: Some(vec![i]),
        overwrite: true,
        output_folder: Some(pasta.to_string_lossy().into_owned()),
        initial_peers: Some(r.seen_peers),
        trackers: Some(alvo.ajudantes),
        ..AddTorrentOptions::default()
    };
    let torrent = sessao
        .add_torrent(AddTorrent::from_bytes(r.torrent_bytes), Some(baixar))
        .await
        .map_err(nao_abriu)?
        .into_handle()
        .ok_or_else(|| recusa("o torrent não pôde ser aberto"))?;
    Ok((sessao, torrent, i, tamanho))
}

/// Encerra as conexões e apaga a pasta, sem prender quem chamou.
fn apagar(tarefas: Runtime, sessao: Option<(Arc<Session>, Id20)>, pasta: PathBuf) {
    APAGANDO.fetch_add(1, Relaxed);
    let limpar = move || {
        if let Some((s, id)) = sessao {
            let fechar =
                async { tokio::time::timeout(Duration::from_secs(2), s.delete(TorrentIdOrHash::Hash(id), true)).await };
            _ = tarefas.block_on(fechar);
        }
        tarefas.shutdown_timeout(Duration::from_secs(1));
        for espera in [0, 100, 300, 1000, 3000] {
            thread::sleep(Duration::from_millis(espera));
            if fs::remove_dir_all(&pasta).is_ok() || !Path::new(&pasta).exists() {
                break;
            }
        }
        APAGANDO.fetch_sub(1, Relaxed);
    };
    if thread::Builder::new().name("apagar".into()).spawn(limpar).is_err() {
        APAGANDO.fetch_sub(1, Relaxed);
    }
}

impl Drop for Ativo {
    fn drop(&mut self) {
        self.fim.cancel();
        if let Some(t) = self.tarefas.take() {
            let quem = (Arc::clone(&self.sessao), self.torrent.info_hash());
            apagar(t, Some(quem), std::mem::take(&mut self.pasta));
        }
    }
}

struct Leitor {
    chega: mpsc::Receiver<io::Result<Vec<u8>>>,
    atual: Vec<u8>,
    lido: usize,
}

impl Read for Leitor {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.lido == self.atual.len() {
            match self.chega.blocking_recv() {
                Some(v) => (self.atual, self.lido) = (v?, 0),
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.atual.len() - self.lido);
        buf[..n].copy_from_slice(&self.atual[self.lido..self.lido + n]);
        self.lido += n;
        Ok(n)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const CODIGO: &str = "08ada5a7a6183aae1e09d831df6748d566095a10";

    #[test]
    fn link_ida_e_volta() {
        let l = link(
            CODIGO,
            Some(3),
            "Série/E 01.mkv",
            Some((1, 2)),
            &["udp://a.b:80/announce", "dht:x", "file:c"],
        )
        .unwrap();
        let a = Alvo::ler(&l).unwrap();
        assert_eq!(a.codigo, CODIGO);
        assert_eq!((a.arquivo, a.nome.as_str()), (Some(3), "Série/E 01.mkv"));
        assert_eq!(a.episodio, Some((1, 2)));
        assert_eq!(a.ajudantes, ["udp://a.b:80/announce"]);
        assert!(link("abc", None, "", None, &[]).is_none());
        assert!(link(&format!("{}&tr=x", &CODIGO[..35]), None, "", None, &[]).is_none());
    }

    #[test]
    fn escolhe_o_video() {
        let v = |n: &str, t| (n.to_string(), t);
        let arquivos = [
            v("leia.txt", 1),
            v("p/E01.mkv", 5),
            v("p/E02.mkv", 9),
            v("p/S01E03.mkv", 7),
            v("p/capa.jpg", 99),
        ];
        let a = |arquivo, nome: &str| Alvo {
            arquivo,
            nome: nome.into(),
            ..Alvo::default()
        };
        assert_eq!(a(Some(1), "").escolher(&arquivos), Some(1));
        assert_eq!(a(Some(4), "").escolher(&arquivos), Some(2));
        assert_eq!(a(Some(50), "e01.mkv").escolher(&arquivos), Some(1));
        assert_eq!(a(None, "").escolher(&arquivos[..1]), None);
        let do_episodio = Alvo {
            episodio: Some((1, 3)),
            ..Alvo::default()
        };
        assert_eq!(do_episodio.escolher(&arquivos), Some(3));
    }

    #[test]
    fn so_abre_o_que_o_player_pediu() {
        let l = link(CODIGO, None, "", None, &[]).unwrap();
        assert_eq!(abrir(&l, None).err().unwrap().kind(), io::ErrorKind::NotFound);
    }

    /// Usa a rede: Sintel, da Blender Foundation, em Creative Commons.
    #[test]
    #[ignore = "usa a rede"]
    fn toca_um_filme_livre() {
        let l = link(
            CODIGO,
            None,
            "",
            None,
            &[
                "udp://tracker.opentrackr.org:1337/announce",
                "udp://explodie.org:6969/announce",
                "udp://tracker.torrent.eu.org:451/announce",
            ],
        )
        .unwrap();
        permitir(vec![l.clone()]);
        let t = Instant::now();
        let mut a = abrir(&l, None).unwrap();
        println!("abriu em {:?}: {:?} bytes", t.elapsed(), a.tamanho);
        let mut b = vec![0; 1 << 20];
        a.corpo.read_exact(&mut b).unwrap();
        println!("primeiro MB em {:?}; {:?}", t.elapsed(), situacao());
        assert_eq!(&b[4..8], b"ftyp");
        let n = a.tamanho.unwrap();
        let mut fim = abrir(&l, Some((n - 1000, None))).unwrap();
        let mut v = Vec::new();
        fim.corpo.read_to_end(&mut v).unwrap();
        assert_eq!(v.len(), 1000);
        println!("fim do arquivo em {:?}; {:?}", t.elapsed(), situacao());
        let pasta = controle().ativo.as_ref().unwrap().pasta.clone();
        assert!(pasta.exists());
        let t = Instant::now();
        encerrar();
        println!("fechou em {:?}", t.elapsed());
        assert!(!pasta.exists());
        assert!(a.corpo.read_to_end(&mut v).is_ok());
    }
}
