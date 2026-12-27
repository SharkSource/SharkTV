//! Vídeos da Usenet: o arquivo `.nzb` diz em que mensagens dos servidores de notícias está cada
//! pedaço, e o vídeo toca enquanto elas chegam, sem guardar nada no disco.

use crate::formato::Fonte;
use crate::ftp::separar;
use crate::rede::{self, Aberta, Faixa, falha, recusa};
use crate::torrent::escolher;
use crate::vaga::{Momento, Vaga};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;
use usenet::article::{self, ArticleError};
use usenet::manifest::OutputFile;
use usenet::nntp::{NntpError, Priority};
use usenet::{Nzb, Pool, ResolveError, Server};

const PREFIXO: &str = "nzb:";
const LIMITE_DO_NZB: u64 = 64 * 1024 * 1024;
/// Conexões por servidor, se o addon não disser quantas a conta permite.
const CONEXOES: u16 = 8;
const MAXIMO_DE_CONEXOES: u16 = 30;
/// Pedaços baixados à frente do que está tocando; cada um tem perto de 700 KB.
const A_FRENTE: usize = 12;
/// Pedaços já lidos que ficam na memória, para os saltos curtos.
const GUARDADOS: usize = 6;

static ABERTO: Vaga<Ativo> = Vaga::nova();

pub fn eh_nzb(url: &str) -> bool {
    url.starts_with(PREFIXO)
}

pub(crate) fn permitir(urls: Vec<String>) {
    ABERTO.permitir(urls);
}

pub(crate) fn ficou(url: &str) {
    ABERTO.ficou(url);
}

pub(crate) fn situacao() -> Option<String> {
    matches!(ABERTO.momento()?, Momento::Abrindo).then(|| "Procurando o vídeo na Usenet…".into())
}

/// O que o endereço `nzb:` pede. Leva a conta do servidor, então nunca vai para uma mensagem.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Alvo {
    pub nzb: String,
    /// `nntps://usuário:senha@servidor:porta/conexões`
    pub servidores: Vec<String>,
    pub indice: Option<usize>,
    pub nome: String,
    pub episodio: Option<(u16, u16)>,
}

impl Alvo {
    /// Sem nenhum servidor que dê para usar, não há de onde baixar.
    pub fn link(&self) -> Option<String> {
        self.servidores.iter().find_map(|s| servidor(s, 0))?;
        serde_json::to_string(self).ok().map(|j| PREFIXO.to_string() + &j)
    }
}

fn servidor(url: &str, ordem: i32) -> Option<Server> {
    let tls = url.starts_with("nntps://");
    if !tls && !url.starts_with("nntp://") {
        return None;
    }
    let e = separar(url)?;
    let quebra = |t: &str| t.contains(['\r', '\n', '\0']);
    if quebra(&e.usuario) || quebra(&e.senha) || quebra(&e.servidor) {
        return None;
    }
    let conexoes = e.resto.trim_matches('/').parse().unwrap_or(CONEXOES);
    Some(Server {
        host: e.servidor,
        port: e.porta.unwrap_or(if tls { 563 } else { 119 }),
        tls,
        username: e.usuario,
        password: e.senha,
        connections: conexoes.clamp(1, MAXIMO_DE_CONEXOES),
        priority: ordem,
        pipeline: Server::DEFAULT_PIPELINE,
    })
}

type Pedaco = Arc<Vec<u8>>;

struct Ativo {
    tarefas: Option<Runtime>,
    dados: Arc<Dados>,
}

struct Dados {
    servidores: Pool,
    video: OutputFile,
    a_frente: usize,
    guardados: Mutex<VecDeque<(usize, Pedaco)>>,
}

impl Drop for Ativo {
    fn drop(&mut self) {
        // Sem esperar as conexões se despedirem.
        if let Some(t) = self.tarefas.take() {
            t.shutdown_background();
        }
    }
}

/// Um trecho do vídeo, como uma resposta de servidor.
pub(crate) fn abrir(url: &str, faixa: Faixa) -> io::Result<Aberta> {
    let a = ABERTO.pegar(url, |fim| Ativo::novo(url, fim))?;
    let tamanho = a.dados.video.size;
    let (de, ate) = faixa.unwrap_or_default();
    let ate = ate.map_or(tamanho, |x| (x + 1).min(tamanho));
    let pedacos = &a.dados.video.pieces;
    Ok(Aberta {
        url: url.into(),
        tamanho: Some(tamanho),
        parcial: true,
        corpo: Box::new(Leitor {
            proximo: pedacos.partition_point(|p| p.offset + p.length <= de),
            pos: de,
            ate,
            fila: VecDeque::new(),
            entregues: 0,
            atual: Pedaco::default(),
            comeca: de,
            a,
        }),
    })
}

fn em_palavras(e: ResolveError) -> io::Error {
    match e {
        ResolveError::Compressed { .. } => recusa("o vídeo foi comprimido em RAR, que o app não descomprime"),
        ResolveError::Encrypted { .. } => recusa("o arquivo compactado tem senha"),
        ResolveError::Empty => recusa("o nzb não tem vídeo"),
        ResolveError::Article { error, .. } => do_artigo(&error),
        _ => recusa("o vídeo está incompleto na Usenet"),
    }
}

fn do_artigo(e: &ArticleError) -> io::Error {
    use NntpError::{Login, Refused};
    match e {
        e if e.is_missing() => recusa("o vídeo já saiu dos servidores da Usenet"),
        ArticleError::Nntp(Login { .. }) => recusa("o servidor de Usenet recusou a conta"),
        ArticleError::Nntp(Refused { .. }) => recusa("o servidor de Usenet recusou a conexão"),
        ArticleError::Nntp(_) => falha("falha de rede com o servidor de Usenet"),
        ArticleError::Yenc { .. } => recusa("o vídeo chegou estragado da Usenet"),
    }
}

impl Ativo {
    fn novo(url: &str, fim: &AtomicBool) -> io::Result<Self> {
        let errado = || recusa("o link da Usenet está errado");
        let alvo: Alvo = url
            .strip_prefix(PREFIXO)
            .and_then(|j| serde_json::from_str(j).ok())
            .ok_or_else(errado)?;
        if !alvo.nzb.starts_with("http://") && !alvo.nzb.starts_with("https://") {
            return Err(errado());
        }
        let mut nzb = Vec::new();
        rede::abrir(&Fonte::nova(alvo.nzb), None)?
            .corpo
            .take(LIMITE_DO_NZB)
            .read_to_end(&mut nzb)?;
        let nzb = Nzb::parse(&nzb).map_err(|_| recusa("o arquivo nzb está errado"))?;
        let servidores: Vec<Server> = alvo
            .servidores
            .iter()
            .zip(0..)
            .filter_map(|(s, i)| servidor(s, i))
            .collect();
        let conexoes: usize = servidores.iter().map(|s| usize::from(s.connections)).sum();
        let tarefas = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("usenet")
            .enable_all()
            .build()?;
        let (manifesto, servidores) = tarefas.block_on(async {
            let p = Pool::new(servidores);
            let achar = usenet::resolve(&nzb, &p);
            tokio::pin!(achar);
            loop {
                match tokio::time::timeout(Duration::from_millis(100), achar.as_mut()).await {
                    Ok(r) => return r.map(|m| (m, p.with_priority(Priority::Urgent))).map_err(em_palavras),
                    Err(_) if fim.load(Relaxed) => return Err(recusa("o vídeo foi fechado")),
                    Err(_) => {}
                }
            }
        })?;
        let mut arquivos = manifesto.files;
        let nomes: Vec<_> = arquivos.iter().map(|f| (f.path.clone(), f.size)).collect();
        let i = escolher(&nomes, alvo.indice, &alvo.nome, alvo.episodio)
            .ok_or_else(|| recusa("o nzb não tem um vídeo que toque direto"))?;
        Ok(Self {
            tarefas: Some(tarefas),
            dados: Arc::new(Dados {
                servidores,
                video: arquivos.swap_remove(i),
                a_frente: conexoes.clamp(2, A_FRENTE),
                guardados: Mutex::default(),
            }),
        })
    }
}

impl Dados {
    async fn pedaco(self: Arc<Self>, i: usize) -> io::Result<Pedaco> {
        let guardados = || self.guardados.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = guardados().iter().find(|g| g.0 == i) {
            return Ok(Arc::clone(&p.1));
        }
        let p = &self.video.pieces[i];
        let mut dados = article::fetch(&self.servidores, &p.ids)
            .await
            .map_err(|e| do_artigo(&e))?
            .data;
        let (de, ate) = (p.skip as usize, (p.skip + p.length) as usize);
        if dados.len() < ate {
            return Err(recusa("o vídeo está incompleto na Usenet"));
        }
        dados.truncate(ate);
        dados.drain(..de);
        let dados = Arc::new(dados);
        let mut g = guardados();
        if g.len() >= GUARDADOS {
            g.pop_front();
        }
        g.push_back((i, Arc::clone(&dados)));
        Ok(dados)
    }
}

/// Lê o vídeo pedindo alguns pedaços à frente, mais deles quanto mais tempo ficar no mesmo lugar.
struct Leitor {
    a: Arc<Ativo>,
    proximo: usize,
    pos: u64,
    ate: u64,
    fila: VecDeque<JoinHandle<io::Result<Pedaco>>>,
    entregues: usize,
    atual: Pedaco,
    /// Onde `atual` começa no vídeo.
    comeca: u64,
}

impl Drop for Leitor {
    fn drop(&mut self) {
        self.fila.iter().for_each(JoinHandle::abort);
    }
}

impl Read for Leitor {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.ate || b.is_empty() {
            return Ok(0);
        }
        let d = &self.a.dados;
        if self.pos >= self.comeca + self.atual.len() as u64 {
            let tarefas = self.a.tarefas.as_ref().ok_or_else(|| falha("o vídeo foi fechado"))?;
            let quantos = (1 + self.entregues * 2).min(d.a_frente);
            while self.fila.len() < quantos {
                let i = self.proximo + self.fila.len();
                if d.video.pieces.get(i).is_none_or(|p| p.offset >= self.ate) {
                    break;
                }
                self.fila.push_back(tarefas.spawn(Arc::clone(d).pedaco(i)));
            }
            let p = self
                .fila
                .pop_front()
                .ok_or_else(|| recusa("o vídeo está incompleto na Usenet"))?;
            self.atual = tarefas.block_on(p).map_err(|_| falha("o vídeo foi fechado"))??;
            self.comeca = d.video.pieces[self.proximo].offset;
            self.proximo += 1;
            self.entregues += 1;
        }
        let resto = &self.atual[(self.pos - self.comeca) as usize..];
        let n = resto.len().min(b.len()).min((self.ate - self.pos) as usize);
        b[..n].copy_from_slice(&resto[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use usenet::fake::{FakeServer, Posting};

    fn conferir(postagem: &Posting, nome: &str, video: &[u8]) {
        let s = FakeServer::start();
        s.add(postagem);
        let alvo = Alvo {
            nzb: "http://x/".into(),
            servidores: vec![format!("nntp://eu:s%40nha@127.0.0.1:{}/3", s.port())],
            nome: nome.into(),
            ..Alvo::default()
        };
        // Do nzb pronto em diante, sem precisar de um servidor de páginas.
        let nzb = Nzb::parse(&postagem.nzb).unwrap();
        let tarefas = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let conta = s.config(3, 0);
        let (m, servidores) = tarefas.block_on(async {
            let p = Pool::new(vec![conta]);
            (usenet::resolve(&nzb, &p).await.unwrap(), p)
        });
        let nomes: Vec<_> = m.files.iter().map(|f| (f.path.clone(), f.size)).collect();
        let i = escolher(&nomes, None, &alvo.nome, None).unwrap();
        let a = Arc::new(Ativo {
            tarefas: Some(tarefas),
            dados: Arc::new(Dados {
                servidores,
                video: m.files[i].clone(),
                a_frente: 4,
                guardados: Mutex::default(),
            }),
        });
        for (de, ate) in [
            (0, video.len()),
            (12_345, 12_350),
            (70_000, 199_999),
            (199_990, 200_000),
        ] {
            let mut v = Vec::new();
            let l = Leitor {
                proximo: a
                    .dados
                    .video
                    .pieces
                    .partition_point(|p| p.offset + p.length <= de as u64),
                pos: de as u64,
                ate: ate as u64,
                fila: VecDeque::new(),
                entregues: 0,
                atual: Pedaco::default(),
                comeca: de as u64,
                a: Arc::clone(&a),
            };
            { l }.read_to_end(&mut v).unwrap();
            assert!(v == video[de..ate], "{de}..{ate}");
        }
    }

    #[test]
    fn toca_do_meio_solto_e_em_rar() {
        let video: Vec<u8> = (0..200_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        conferir(
            &Posting::new("Filme", &[("filme.mkv", &video), ("leia.txt", b"oi")], 9_000),
            "",
            &video,
        );
        conferir(
            &Posting::stored_rar("Filme", "filme.mkv", &video, 60_000, 9_000),
            "filme.mkv",
            &video,
        );
    }

    #[test]
    fn le_a_conta_do_addon() {
        let s = servidor("nntps://eu:s%40nha@news.exemplo.com:443/20", 1).unwrap();
        assert_eq!(
            (s.host.as_str(), s.port, s.tls, s.connections),
            ("news.exemplo.com", 443, true, 20)
        );
        assert_eq!((s.username.as_str(), s.password.as_str()), ("eu", "s@nha"));
        let s = servidor("nntp://news.exemplo.com", 0).unwrap();
        assert_eq!((s.port, s.tls, s.connections), (119, false, CONEXOES));
        assert!(servidor("http://news.exemplo.com", 0).is_none());
        assert!(servidor("nntp://a%0D%0AB:c@x.com", 0).is_none());
        assert!(Alvo::default().link().is_none());
    }
}
