//! HTTP: textos das listas (com cópia local) e leitura contínua para o player.

use crate::dados;
use crate::formato::Fonte;
use crate::{ftp, noticias, pacote, torrent};
use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use ureq::http::Response;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, Body, ResponseExt};

const AGENTE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) SharkTV/0.1";
const LIMITE_TEXTO: u64 = 200 * 1024 * 1024;
const LIMITE_CURTO: u64 = 8 * 1024 * 1024;

static CLIENTE: LazyLock<Agent> = LazyLock::new(|| {
    Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .user_agent(AGENTE)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_recv_response(Some(Duration::from_secs(12)))
        .timeout_per_read(Some(Duration::from_secs(12)))
        .max_idle_connections(6)
        .max_idle_connections_per_host(2)
        .build()
        .into()
});

/// Só para capas e logos: mais conexões por servidor e desistência mais cedo.
static CLIENTE_IMAGENS: LazyLock<Agent> = LazyLock::new(|| {
    Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .user_agent(AGENTE)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(12)))
        .timeout_per_read(Some(Duration::from_secs(12)))
        .max_idle_connections(48)
        .max_idle_connections_per_host(24)
        .build()
        .into()
});

/// Baixa uma imagem enquanto `quer` disser que ela ainda é necessária.
pub fn imagem(url: &str, quer: impl Fn() -> bool) -> io::Result<Vec<u8>> {
    let r = CLIENTE_IMAGENS.get(url).call().map_err(erro_http)?;
    let mut corpo = r.into_body().into_with_config().limit(8 * 1024 * 1024).reader();
    let comeco = Instant::now();
    let mut v = Vec::with_capacity(96 * 1024);
    loop {
        if (&mut corpo).take(16 * 1024).read_to_end(&mut v)? == 0 {
            return Ok(v);
        }
        // Largar no meio custa a conexão; só compensa quando ela está lenta.
        if comeco.elapsed() > Duration::from_secs(1) && !quer() {
            return Err(falha("saiu da tela"));
        }
    }
}

/// Um erro que pode passar sozinho, como a rede fora do ar.
pub fn passageiro(e: &io::Error) -> bool {
    e.kind() != io::ErrorKind::NotFound
}

pub fn falha(e: impl ToString) -> io::Error {
    io::Error::other(e.to_string())
}

const SEM_SERVIDOR: &str = "servidor não encontrado, confira o endereço e a conexão";

/// O erro de rede do Windows, que vem em inglês ou sem explicação.
pub(crate) fn em_palavras(e: &io::Error) -> &'static str {
    use io::ErrorKind::{
        ConnectionAborted, ConnectionRefused, ConnectionReset, HostUnreachable, NetworkUnreachable, TimedOut,
        UnexpectedEof,
    };
    // Os códigos do Windows para um nome que não existe ou não pôde ser consultado.
    if matches!(e.raw_os_error(), Some(11001..=11004)) {
        return SEM_SERVIDOR;
    }
    match e.kind() {
        ConnectionRefused => "o servidor recusou a conexão",
        ConnectionReset | ConnectionAborted | UnexpectedEof => "a conexão caiu",
        TimedOut => "o servidor demorou demais",
        HostUnreachable | NetworkUnreachable => "não há caminho até o servidor, confira a conexão",
        _ => "falha de rede",
    }
}

/// Erro que não adianta tentar de novo: o player passa para a próxima fonte.
pub(crate) fn recusa(e: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, e)
}

/// Mensagem sem endereço: os links das listas costumam levar usuário e senha.
/// Recusa do servidor (404, 403…) volta como `NotFound`; o resto pode dar certo depois.
fn erro_http(e: ureq::Error) -> io::Error {
    let recusou = matches!(e, ureq::Error::StatusCode(c) if (400..500).contains(&c) && c != 408 && c != 429);
    let tipo = if recusou {
        io::ErrorKind::NotFound
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(
        tipo,
        match e {
            ureq::Error::StatusCode(c) => format!("o servidor respondeu {c}"),
            ureq::Error::Timeout(_) => "o servidor demorou demais".into(),
            ureq::Error::HostNotFound => SEM_SERVIDOR.into(),
            ureq::Error::Io(e) => em_palavras(&e).into(),
            _ => "não foi possível abrir o endereço".into(),
        },
    )
}

/// Texto de um serviço público, com os cabeçalhos que ele pede. Chave recusada volta como
/// `PermissionDenied`.
pub fn texto_com(url: &str, cabecalhos: &[(&str, &str)]) -> io::Result<String> {
    let mut p = CLIENTE.get(url);
    for (n, v) in cabecalhos {
        p = p.header(*n, *v);
    }
    match p.call() {
        Ok(r) => r
            .into_body()
            .into_with_config()
            .limit(LIMITE_TEXTO)
            .read_to_string()
            .map_err(erro_http),
        Err(ureq::Error::StatusCode(401)) => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        Err(e) => Err(erro_http(e)),
    }
}

fn pedir(fonte: &Fonte, faixa: Option<(u64, Option<u64>)>, crua: bool) -> io::Result<Response<Body>> {
    let mut p = CLIENTE.get(&fonte.url);
    if let Some(r) = &fonte.referer {
        p = p.header("Referer", r);
    }
    if let Some(a) = &fonte.agente {
        p = p.header("User-Agent", a);
    }
    for (n, v) in &fonte.cabecalhos {
        p = p.header(n, v);
    }
    if crua {
        p = p.header("Accept-Encoding", "identity");
    }
    if let Some((de, ate)) = faixa {
        let ate = ate.map_or(String::new(), |a| a.to_string());
        p = p.header("Range", format!("bytes={de}-{ate}"));
    }
    p.call().map_err(erro_http)
}

/// Resposta pequena, com prazo para chegar inteira.
pub fn bytes_curtos(url: &str, prazo: Duration) -> io::Result<Vec<u8>> {
    let p = CLIENTE.get(url).config().timeout_global(Some(prazo)).build();
    let r = p.call().map_err(erro_http)?;
    let b = r.into_body().into_with_config().limit(LIMITE_CURTO).read_to_vec();
    b.map_err(erro_http)
}

pub fn texto_curto(url: &str, prazo: Duration) -> io::Result<String> {
    String::from_utf8(bytes_curtos(url, prazo)?).map_err(|_| falha("a resposta não é um texto"))
}

pub fn texto(url: &str) -> io::Result<String> {
    em_texto(pedir(&Fonte::nova(url), None, false)?)
}

fn em_texto(r: Response<Body>) -> io::Result<String> {
    let bytes = r
        .into_body()
        .into_with_config()
        .limit(LIMITE_TEXTO)
        .read_to_vec()
        .map_err(erro_http)?;
    Ok(String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect()))
}

/// O texto do servidor, guardado em cópia cifrada; sem rede, a última cópia.
pub fn texto_guardado(url: &str) -> io::Result<String> {
    match atualizar_copia(url) {
        Ok(Some(t)) => Ok(t),
        Ok(None) => dados::ler_copia(url).ok_or_else(|| falha("a cópia da lista sumiu")),
        Err(e) => dados::ler_copia(url).ok_or(e),
    }
}

/// Confere se a cópia guardada ainda vale e devolve o texto novo quando não vale mais.
///
/// Com a marca (`ETag`) da última resposta, o servidor não reenvia o que é igual.
pub fn atualizar_copia(url: &str) -> io::Result<Option<String>> {
    let chave = format!("{url}#etag");
    let antiga = dados::ler_copia(url);
    let mut p = CLIENTE.get(url);
    if antiga.is_some()
        && let Some(m) = dados::ler_copia(&chave)
    {
        p = p.header("If-None-Match", m);
    }
    let r = p.call().map_err(erro_http)?;
    if r.status().as_u16() == 304 {
        return Ok(None);
    }
    let marca = r.headers().get("etag").and_then(|v| v.to_str().ok()).map(String::from);
    let t = em_texto(r)?;
    // Redes com página de login respondem no lugar do servidor; a cópia boa fica.
    if t.trim_start().starts_with('<') {
        return Err(falha("o servidor devolveu uma página em vez da lista"));
    }
    let mudou = antiga.as_ref() != Some(&t);
    if mudou {
        dados::guardar_copia(url, &t);
    }
    if let Some(m) = marca {
        dados::guardar_copia(&chave, &m);
    }
    Ok(mudou.then_some(t))
}

/// Diz o que o player pode abrir a partir de agora. Torrents, compactados e Usenet mantêm algo
/// aberto entre um pedido e outro; o que ficou de fora é fechado e apagado.
pub(crate) fn permitir(urls: &[String]) {
    let so = |serve: fn(&str) -> bool| urls.iter().filter(|u| serve(u)).cloned().collect();
    torrent::permitir(so(torrent::eh_torrent));
    pacote::permitir(so(pacote::eh_pacote));
    noticias::permitir(so(noticias::eh_nzb));
}

/// O player ficou com esta fonte: as outras tentativas não servem mais.
pub(crate) fn ficou(url: &str) {
    torrent::ficou(url);
    pacote::ficou(url);
    noticias::ficou(url);
}

/// O que dizer enquanto o vídeo não aparece.
pub fn situacao() -> Option<String> {
    torrent::situacao()
        .or_else(pacote::situacao)
        .or_else(noticias::situacao)
}

/// Primeiro e último byte pedidos; sem o último, até o fim.
pub(crate) type Faixa = Option<(u64, Option<u64>)>;

/// Resposta aberta: endereço final (depois dos redirecionamentos) e corpo.
pub struct Aberta {
    pub url: String,
    pub tamanho: Option<u64>,
    pub parcial: bool,
    pub corpo: Box<dyn Read + Send>,
}

/// Endereço de um arquivo deste computador, como uma gravação.
pub fn do_arquivo(caminho: &std::path::Path) -> Fonte {
    Fonte::nova(format!("file:{}", caminho.display()))
}

fn abrir_arquivo(caminho: &str, faixa: Faixa) -> io::Result<Aberta> {
    // Um caminho de rede em uma lista faria o Windows se identificar a um servidor qualquer.
    if caminho.starts_with(['\\', '/']) {
        return Err(falha("só abre arquivos deste computador"));
    }
    let mut f = std::fs::File::open(caminho)?;
    let tamanho = f.metadata()?.len();
    let (de, ate) = faixa.unwrap_or_default();
    f.seek(SeekFrom::Start(de))?;
    let ate = ate.map_or(tamanho, |a| a + 1);
    Ok(Aberta {
        url: format!("file:{caminho}"),
        tamanho: Some(tamanho),
        parcial: true,
        corpo: Box::new(f.take(ate.saturating_sub(de))),
    })
}

pub(crate) fn abrir(fonte: &Fonte, faixa: Faixa) -> io::Result<Aberta> {
    if let Some(caminho) = fonte.url.strip_prefix("file:") {
        return abrir_arquivo(caminho, faixa);
    }
    if torrent::eh_torrent(&fonte.url) {
        return torrent::abrir(&fonte.url, faixa);
    }
    if ftp::eh_ftp(&fonte.url) {
        return ftp::abrir(&fonte.url, faixa);
    }
    if pacote::eh_pacote(&fonte.url) {
        return pacote::abrir(fonte, faixa);
    }
    if noticias::eh_nzb(&fonte.url) {
        return noticias::abrir(&fonte.url, faixa);
    }
    let r = pedir(fonte, faixa, true)?;
    let cabecalho = |n: &str| r.headers().get(n).and_then(|v| v.to_str().ok());
    let parcial = r.status().as_u16() == 206;
    let tamanho = if parcial {
        cabecalho("content-range")
            .and_then(|c| c.rsplit('/').next())
            .and_then(|t| t.parse().ok())
    } else {
        cabecalho("content-length").and_then(|t| t.parse().ok())
    };
    Ok(Aberta {
        url: r.get_uri().to_string(),
        tamanho,
        parcial,
        corpo: Box::new(r.into_body().into_with_config().limit(u64::MAX).reader()),
    })
}

/// Arquivo remoto como `Read + Seek`, reaberto no mesmo byte se a conexão cair.
/// Guarda os últimos blocos: os índices de MKV são lidos aos saltos, e sem isso
/// cada salto custaria uma conexão nova.
pub struct Arquivo {
    fonte: Fonte,
    corpo: Option<Box<dyn Read + Send>>,
    /// Onde a conexão aberta está.
    chegou: u64,
    pos: u64,
    tamanho: u64,
    blocos: VecDeque<(u64, Vec<u8>)>,
}

const BLOCO: u64 = 64 * 1024;
const BLOCOS: usize = 12;
/// Até aqui, avançar lendo custa menos do que abrir outra conexão.
const SALTO_CURTO: u64 = 512 * 1024;

impl Arquivo {
    pub fn novo(fonte: Fonte, tamanho: u64) -> Self {
        Self {
            fonte,
            corpo: None,
            chegou: 0,
            pos: 0,
            tamanho,
            blocos: VecDeque::new(),
        }
    }

    /// Já inteiro na memória, para os testes dos formatos.
    #[cfg(test)]
    pub fn da_memoria(dados: &[u8]) -> Self {
        Self {
            blocos: dados
                .chunks(BLOCO as usize)
                .zip(0..)
                .map(|(b, i)| (i * BLOCO, b.to_vec()))
                .collect(),
            ..Self::novo(Fonte::nova("http://127.0.0.1:9/"), dados.len() as u64)
        }
    }

    /// O mesmo arquivo por outra conexão, aberta só se for lida.
    pub fn outro(&self) -> Self {
        Self::novo(self.fonte.clone(), self.tamanho)
    }

    pub fn tamanho(&self) -> u64 {
        self.tamanho
    }

    pub fn ler_exato(&mut self, pos: u64, quantos: usize) -> io::Result<Vec<u8>> {
        if pos + quantos as u64 > self.tamanho {
            return Err(falha("o vídeo está incompleto no servidor"));
        }
        self.pos = pos;
        let mut v = vec![0; quantos];
        self.read_exact(&mut v)?;
        Ok(v)
    }

    fn baixar(&mut self, inicio: u64) -> io::Result<Vec<u8>> {
        let quantos = BLOCO.min(self.tamanho - inicio) as usize;
        // Aproveita a memória do bloco mais antigo.
        let mut v = if self.blocos.len() >= BLOCOS {
            self.blocos.pop_front().map(|b| b.1).unwrap_or_default()
        } else {
            Vec::new()
        };
        v.clear();
        v.resize(quantos, 0);
        let mut lidos = 0;
        let mut erro = None;
        for espera in [0, 300, 1000, 2000, 3000, 4000] {
            let alvo = inicio + lidos as u64;
            if let Some(c) = &mut self.corpo {
                let falta = alvo.wrapping_sub(self.chegou);
                if alvo < self.chegou
                    || falta > SALTO_CURTO
                    || io::copy(&mut c.take(falta), &mut io::sink()).ok() != Some(falta)
                {
                    self.corpo = None;
                }
            }
            if self.corpo.is_none() {
                std::thread::sleep(Duration::from_millis(espera));
                match abrir(&self.fonte, Some((alvo, None))) {
                    Ok(a) if a.parcial || alvo == 0 => self.corpo = Some(a.corpo),
                    Ok(_) => return Err(falha("o servidor não permite avançar neste vídeo")),
                    Err(e) => {
                        if !passageiro(&e) {
                            return Err(e);
                        }
                        erro = Some(e);
                        continue;
                    }
                }
            }
            self.chegou = alvo;
            let c = self.corpo.as_mut().unwrap();
            while lidos < quantos {
                match c.read(&mut v[lidos..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        lidos += n;
                        self.chegou += n as u64;
                    }
                    Err(e) => {
                        erro = Some(e);
                        break;
                    }
                }
            }
            if lidos == quantos {
                return Ok(v);
            }
            self.corpo = None;
        }
        Err(erro.unwrap_or_else(|| falha("a conexão caiu")))
    }
}

impl Read for Arquivo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.tamanho || buf.is_empty() {
            return Ok(0);
        }
        let inicio = self.pos / BLOCO * BLOCO;
        // O bloco em uso quase sempre é o último baixado.
        let i = match self.blocos.iter().rposition(|b| b.0 == inicio) {
            Some(i) => i,
            None => {
                let b = self.baixar(inicio)?;
                self.blocos.push_back((inicio, b));
                self.blocos.len() - 1
            }
        };
        let resto = &self.blocos[i].1[(self.pos - inicio) as usize..];
        let n = resto.len().min(buf.len());
        buf[..n].copy_from_slice(&resto[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Arquivo {
    fn seek(&mut self, para: SeekFrom) -> io::Result<u64> {
        self.pos = match para {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.pos.saturating_add_signed(d),
            SeekFrom::End(d) => self.tamanho.saturating_add_signed(d),
        };
        Ok(self.pos)
    }
}

/// Junta um endereço relativo ao da playlist.
pub fn juntar(base: &str, rel: &str) -> String {
    if rel.contains("://") {
        return rel.to_string();
    }
    let sem_consulta = base.split(['?', '#']).next().unwrap_or(base);
    let inicio = sem_consulta.find("://").map_or(0, |i| i + 3);
    let raiz = sem_consulta[inicio..]
        .find('/')
        .map_or(sem_consulta.len(), |i| inicio + i);
    if let Some(r) = rel.strip_prefix("//") {
        return format!("{}//{r}", &sem_consulta[..inicio.saturating_sub(2)]);
    }
    if rel.starts_with('/') {
        return format!("{}{rel}", &sem_consulta[..raiz]);
    }
    if rel.starts_with('?') {
        return format!("{sem_consulta}{rel}");
    }
    let pasta = sem_consulta.rfind('/').filter(|&i| i >= raiz).unwrap_or(raiz);
    let mut partes: Vec<&str> = sem_consulta[raiz..pasta].split('/').filter(|p| !p.is_empty()).collect();
    let (caminho, consulta) = rel.split_at(rel.find('?').unwrap_or(rel.len()));
    for p in caminho.split('/') {
        match p {
            "." => {}
            ".." => {
                partes.pop();
            }
            _ => partes.push(p),
        }
    }
    format!("{}/{}{consulta}", &sem_consulta[..raiz], partes.join("/"))
}

#[cfg(test)]
mod testes {
    use super::{SEM_SERVIDOR, juntar, texto_curto};
    use std::time::Duration;

    #[test]
    fn diz_quando_o_servidor_nao_existe() {
        // `.invalid` é reservado: nunca existe, com ou sem internet.
        let e = texto_curto("http://nada.invalid/", Duration::from_secs(10)).unwrap_err();
        assert_eq!(e.to_string(), SEM_SERVIDOR);
    }

    #[test]
    fn enderecos_relativos() {
        let b = "https://h.com/a/b/lista.m3u8?t=1/2";
        assert_eq!(juntar(b, "s.ts?x=1"), "https://h.com/a/b/s.ts?x=1");
        assert_eq!(juntar(b, "../s.ts"), "https://h.com/a/s.ts");
        assert_eq!(juntar(b, "/s.ts"), "https://h.com/s.ts");
        assert_eq!(juntar(b, "//o.com/s.ts"), "https://o.com/s.ts");
        assert_eq!(juntar(b, "http://o.com/s"), "http://o.com/s");
        assert_eq!(juntar("http://h.com", "s.ts"), "http://h.com/s.ts");
    }
}
