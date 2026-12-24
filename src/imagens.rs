//! Capas e logos: baixa só o que ainda está na tela e guarda em disco.
//!
//! O carregador do WinUI não desiste do que já saiu da tela. Em uma rolagem rápida, centenas de
//! pedidos passados ficam na frente dos visíveis, que esperam vários segundos.

use crate::{dados, rede};
use std::collections::{HashMap, HashSet, VecDeque, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, io, thread};

/// Downloads ao mesmo tempo em uma rede boa: cada resposta leva uns 160 ms, quase tudo espera.
const MAXIMO: usize = 24;
const MINIMO: usize = 3;
/// Enquanto um vídeo toca, a rede é dele.
const COM_VIDEO: usize = 1;
/// Respostas mais rápidas que `RAPIDA` abrem espaço para outra; mais lentas que `LENTA`, fecham.
const RAPIDA: Duration = Duration::from_millis(500);
const LENTA: Duration = Duration::from_secs(2);
/// Tentativas em um site qualquer. As capas do TMDB insistem até a rede voltar.
const TENTATIVAS: u32 = 4;
/// Tempo até tentar de novo uma imagem que falhou.
const NOVA_TENTATIVA: Duration = Duration::from_secs(60);
/// Passando do limite, as mais antigas saem até sobrar três quartos dele.
const LIMITE: u64 = 200 * 1024 * 1024;

type Aviso = Box<dyn FnOnce(Option<PathBuf>) + Send>;

struct Espera {
    id: u64,
    url: String,
    urgente: bool,
    tentativas: u32,
    /// Depois de uma falha, a hora de tentar de novo.
    quando: Instant,
    avisar: Aviso,
}

impl Espera {
    /// Marca a próxima tentativa, cada vez mais tarde. `false` quando não vale insistir.
    fn insistir(&mut self) -> bool {
        self.quando = Instant::now() + Duration::from_secs((1 << self.tentativas.min(4)).min(15));
        self.tentativas += 1;
        self.tentativas < TENTATIVAS || do_tmdb(&self.url)
    }
}

struct Fila {
    pedidos: VecDeque<Espera>,
    /// Pedidos que alguém ainda quer, na fila ou em andamento.
    vivos: HashSet<u64>,
    ultimo: u64,
    falhas: HashMap<String, Instant>,
    /// Quantos downloads esta rede aguenta, ajustado a cada resposta.
    limite: usize,
    ativos: usize,
    baixou: Instant,
}

impl Default for Fila {
    fn default() -> Self {
        Self {
            pedidos: VecDeque::new(),
            vivos: HashSet::new(),
            ultimo: 0,
            falhas: HashMap::new(),
            limite: 8,
            ativos: 0,
            baixou: Instant::now(),
        }
    }
}

impl Fila {
    /// Os urgentes passam à frente, na ordem em que chegaram.
    fn incluir(&mut self, url: &str, urgente: bool, avisar: Aviso) -> u64 {
        self.ultimo += 1;
        self.vivos.insert(self.ultimo);
        let i = match urgente {
            true => self.pedidos.iter().position(|p| !p.urgente),
            false => None,
        };
        let p = Espera {
            id: self.ultimo,
            url: url.to_string(),
            urgente,
            tentativas: 0,
            quando: Instant::now(),
            avisar,
        };
        self.pedidos.insert(i.unwrap_or(self.pedidos.len()), p);
        self.ultimo
    }

    /// Tira da fila todos que esperam esta imagem.
    fn iguais(&mut self, url: &str) -> Vec<Espera> {
        let (iguais, resto) = self.pedidos.drain(..).partition(|p| p.url == url);
        self.pedidos = resto;
        Vec::from(iguais)
    }

    /// Tira o primeiro que já pode ir; se só há esperas, diz quanto falta para a próxima.
    fn tirar(&mut self) -> Result<Espera, Option<Duration>> {
        if !self.vagas() {
            return Err(None);
        }
        let agora = Instant::now();
        match self.pedidos.iter().position(|p| p.quando <= agora) {
            Some(i) => Ok(self.pedidos.remove(i).unwrap()),
            None => Err(self.pedidos.iter().map(|p| p.quando - agora).min()),
        }
    }

    fn vagas(&self) -> bool {
        let limite = if VIDEO.load(Relaxed) { COM_VIDEO } else { self.limite };
        self.ativos < limite
    }

    fn ajustar(&mut self, levou: Duration, deu_certo: bool) {
        if deu_certo && levou < RAPIDA {
            self.limite = (self.limite + 1).min(MAXIMO);
        } else if (!deu_certo || levou > LENTA) && self.baixou.elapsed() > Duration::from_secs(1) {
            // Uma vez por segundo: as respostas em andamento ainda são do limite anterior.
            self.limite = (self.limite * 2 / 3).max(MINIMO);
            self.baixou = Instant::now();
        }
    }

    /// Rede em que vale trocar nitidez por rapidez.
    fn lenta(&self) -> bool {
        self.limite <= MINIMO + 1
    }
}

static VIDEO: AtomicBool = AtomicBool::new(false);

static FILA: LazyLock<(Mutex<Fila>, Condvar)> = LazyLock::new(|| {
    for _ in 0..MAXIMO {
        thread::spawn(trabalhar);
    }
    thread::spawn(|| arrumar(&pasta(), LIMITE));
    Default::default()
});

fn fila() -> MutexGuard<'static, Fila> {
    FILA.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Um vídeo começou ou acabou.
pub fn com_video(sim: bool) {
    VIDEO.store(sim, Relaxed);
    if !sim {
        FILA.1.notify_all();
    }
}

/// A mesma capa em 185 pontos, com um terço dos bytes. Só o TMDB tem.
fn menor(url: &str) -> Option<String> {
    (do_tmdb(url) && url.contains("/w342/")).then(|| url.replace("/w342/", "/w185/"))
}

fn do_tmdb(url: &str) -> bool {
    url.starts_with("https://image.tmdb.org/")
}

/// O que já se sabe de uma imagem, sem ir à rede.
pub enum Situacao {
    Pronta(PathBuf),
    Falhou,
    Falta,
}

pub fn situacao(url: &str) -> Situacao {
    if let Some(p) = guardada(url) {
        return Situacao::Pronta(p);
    }
    let lenta = fila().lenta();
    if lenta && let Some(p) = menor(url).and_then(|u| guardada(&u)) {
        Situacao::Pronta(p)
    } else if fila().falhas.get(url).is_some_and(|q| q.elapsed() < NOVA_TENTATIVA) {
        Situacao::Falhou
    } else {
        Situacao::Falta
    }
}

/// Imagem à espera; ao ser solta, sai da fila ou interrompe um download lento.
pub struct Pedido(u64);

impl Drop for Pedido {
    fn drop(&mut self) {
        let mut f = fila();
        f.vivos.remove(&self.0);
        if let Some(i) = f.pedidos.iter().position(|p| p.id == self.0) {
            let saiu = f.pedidos.remove(i);
            drop(f);
            drop(saiu);
        }
    }
}

/// Baixa a imagem e avisa, de outra thread, onde ela ficou. `urgente` passa à frente das outras.
pub fn pedir(url: &str, urgente: bool, avisar: impl FnOnce(Option<PathBuf>) + Send + 'static) -> Pedido {
    let id = fila().incluir(url, urgente, Box::new(avisar));
    FILA.1.notify_one();
    Pedido(id)
}

fn trabalhar() {
    loop {
        let (mut p, lenta) = {
            let mut f = fila();
            loop {
                f = match f.tirar() {
                    Ok(p) => {
                        f.ativos += 1;
                        break (p, f.lenta());
                    }
                    Err(None) => FILA.1.wait(f).unwrap_or_else(PoisonError::into_inner),
                    Err(Some(t)) => FILA.1.wait_timeout(f, t).unwrap_or_else(PoisonError::into_inner).0,
                };
            }
        };
        let url = lenta.then(|| menor(&p.url)).flatten().unwrap_or_else(|| p.url.clone());
        let quer = || fila().vivos.contains(&p.id);
        let comeco = Instant::now();
        // Outro cartão pode ter pedido a mesma imagem.
        let (r, da_rede) = match guardada(&url) {
            Some(c) => (Ok(c), false),
            None => (baixar(&url, p.id, quer), true),
        };
        let mut f = fila();
        f.ativos -= 1;
        let quer = f.vivos.contains(&p.id);
        let passageiro = r.as_ref().is_err_and(rede::passageiro);
        // Um site qualquer fora do ar não diz nada sobre a rede; o TMDB, sim.
        if da_rede && (r.is_ok() || (passageiro && quer && do_tmdb(&p.url))) {
            f.ajustar(comeco.elapsed(), r.is_ok());
        }
        if passageiro && quer && p.insistir() {
            f.pedidos.push_back(p);
            FILA.1.notify_all();
            continue;
        }
        if r.is_err() && quer {
            f.falhas.insert(p.url.clone(), Instant::now());
        }
        // A mesma capa aparece em várias fileiras.
        let mut prontos = if r.is_ok() { f.iguais(&p.url) } else { Vec::new() };
        prontos.push(p);
        for p in &prontos {
            f.vivos.remove(&p.id);
        }
        drop(f);
        FILA.1.notify_all();
        let arquivo = r.ok();
        for p in prontos {
            (p.avisar)(arquivo.clone());
        }
    }
}

fn pasta() -> PathBuf {
    dados::pasta().join("imagens")
}

/// SVG precisa da extensão certa; os outros formatos o Windows reconhece pelo conteúdo.
fn caminho(url: &str, extensao: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    pasta().join(format!("{:016x}.{extensao}", h.finish()))
}

fn guardada(url: &str) -> Option<PathBuf> {
    ["img", "svg"]
        .map(|e| caminho(url, e))
        .into_iter()
        .find(|p| p.is_file())
}

fn baixar(url: &str, id: u64, quer: impl Fn() -> bool) -> io::Result<PathBuf> {
    let b = rede::imagem(url, quer)?;
    let extensao = formato(&b).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let destino = caminho(url, extensao);
    fs::create_dir_all(pasta())?;
    let provisorio = destino.with_extension(format!("{id}.novo"));
    fs::write(&provisorio, b)?;
    fs::rename(provisorio, &destino)?;
    Ok(destino)
}

/// Extensão do arquivo, ou nada quando o servidor mandou uma página no lugar da imagem.
fn formato(b: &[u8]) -> Option<&'static str> {
    const INICIOS: [&[u8]; 5] = [b"\xff\xd8\xff", b"\x89PNG", b"GIF8", b"BM", b"\0\0\x01\0"];
    let webp = b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP");
    if webp || INICIOS.iter().any(|i| b.starts_with(i)) {
        return Some("img");
    }
    let inicio = String::from_utf8_lossy(&b[..b.len().min(1024)]);
    inicio.contains("<svg").then_some("svg")
}

/// Mantém a pasta dentro do limite e tira o que ficou pela metade.
fn arrumar(pasta: &Path, limite: u64) {
    let mut v: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for e in fs::read_dir(pasta).into_iter().flatten().flatten() {
        let Ok(m) = e.metadata() else { continue };
        let quando = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if e.path().extension().is_some_and(|x| x == "novo") {
            // Um arquivo recente pode ser de um download em andamento.
            if quando.elapsed().is_ok_and(|t| t > Duration::from_secs(3600)) {
                _ = fs::remove_file(e.path());
            }
            continue;
        }
        v.push((quando, m.len(), e.path()));
    }
    let mut total: u64 = v.iter().map(|x| x.1).sum();
    if total <= limite {
        return;
    }
    v.sort();
    for (_, n, p) in v {
        if total <= limite / 4 * 3 {
            break;
        }
        if fs::remove_file(p).is_ok() {
            total -= n;
        }
    }
}

/// Apaga todas as imagens guardadas.
pub fn limpar() {
    for e in fs::read_dir(pasta()).into_iter().flatten().flatten() {
        _ = fs::remove_file(e.path());
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn so_guarda_imagens() {
        assert_eq!(formato(b"\xff\xd8\xff\xe0resto"), Some("img"));
        assert_eq!(formato(b"RIFF\x10\0\0\0WEBPVP8 "), Some("img"));
        assert_eq!(formato(b"<?xml version=\"1.0\"?><svg/>"), Some("svg"));
        assert_eq!(formato(b"<!doctype html><title>404</title>"), None);
        assert_eq!(formato(b""), None);
    }

    #[test]
    fn insiste_quando_a_rede_cai() {
        let mut f = Fila::default();
        f.incluir("https://image.tmdb.org/t/p/w342/a.jpg", false, Box::new(|_| ()));
        f.incluir("https://x/logo.png", false, Box::new(|_| ()));
        let (Ok(mut capa), Ok(mut logo)) = (f.tirar(), f.tirar()) else {
            panic!("os dois já podiam ir")
        };
        assert!(matches!(f.tirar(), Err(None)));
        assert!(logo.insistir() && logo.insistir() && logo.insistir() && !logo.insistir());
        assert!((0..50).all(|_| capa.insistir()));
        // Quem espera a vez não segura quem chegou depois.
        f.pedidos.push_back(capa);
        assert!(matches!(f.tirar(), Err(Some(t)) if t <= Duration::from_secs(15)));
        let novo = f.incluir("https://x/b.png", false, Box::new(|_| ()));
        assert!(f.tirar().is_ok_and(|p| p.id == novo));
    }

    #[test]
    fn urgentes_na_frente_e_iguais_juntos() {
        let mut f = Fila::default();
        for (u, urgente) in [("a", false), ("b", false), ("c", true), ("a", true)] {
            f.incluir(u, urgente, Box::new(|_| ()));
        }
        let ordem: Vec<_> = f.pedidos.iter().map(|p| p.url.clone()).collect();
        assert_eq!(ordem, ["c", "a", "a", "b"]);
        assert_eq!(f.iguais("a").len(), 2);
        assert_eq!(f.pedidos.len(), 2);
    }

    #[test]
    fn segue_a_velocidade_da_rede() {
        let mut f = Fila::default();
        for _ in 0..50 {
            f.ajustar(Duration::from_millis(160), true);
        }
        assert_eq!(f.limite, MAXIMO);
        for _ in 0..10 {
            f.baixou = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
            f.ajustar(Duration::from_secs(4), true);
        }
        assert!(f.limite == MINIMO && f.lenta());
        // Respostas do mesmo segundo contam uma vez só.
        f.limite = 12;
        f.baixou = Instant::now();
        f.ajustar(Duration::from_secs(4), false);
        assert_eq!(f.limite, 12);
        let m = menor("https://image.tmdb.org/t/p/w342/a.jpg");
        assert_eq!(m.as_deref(), Some("https://image.tmdb.org/t/p/w185/a.jpg"));
        assert_eq!(menor("https://x/w342/a.jpg"), None);
    }

    #[test]
    fn as_mais_antigas_saem_primeiro() {
        let p = std::env::temp_dir().join(format!("sharktv-imagens-{}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        for i in 0..8u64 {
            let a = fs::File::create(p.join(format!("{i}.img"))).unwrap();
            a.set_len(100).unwrap();
            a.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1000 + i))
                .unwrap();
        }
        arrumar(&p, 800);
        assert_eq!(fs::read_dir(&p).unwrap().count(), 8);
        arrumar(&p, 400);
        let mut restam: Vec<_> = fs::read_dir(&p).unwrap().map(|e| e.unwrap().file_name()).collect();
        restam.sort();
        fs::remove_dir_all(&p).unwrap();
        assert_eq!(restam, ["5.img", "6.img", "7.img"]);
    }
}
