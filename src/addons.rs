//! Addons do Stremio: o app lê o link, confere o que ele oferece e usa só o que sabe tocar.
//!
//! Protocolo: <https://github.com/Stremio/stremio-addon-sdk/blob/master/docs/protocol.md>

use crate::formato::{Fonte, normalizar, qualidade};
use crate::rede::{self, falha};
use crate::torrent::{self, eh_torrent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;
use std::io;
use std::time::Duration;

const MANIFESTO: &str = "/manifest.json";
/// Um addon lento não segura o vídeo.
const PRAZO: Duration = Duration::from_secs(10);
/// Respostas maiores que isto não são de um addon que funcione direito.
const MAXIMO_FONTES: usize = 60;
const MAXIMO_LEGENDAS: usize = 400;

/// O que um addon sabe responder, e para quais códigos.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recurso {
    pub nome: String,
    pub tipos: Vec<String>,
    /// Começo dos códigos aceitos; vazio aceita todos.
    pub prefixos: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Addon {
    /// Pode conter a chave do usuário: nunca aparece inteiro na tela.
    pub url: String,
    pub nome: String,
    pub ligado: bool,
    pub adulto: bool,
    pub recursos: Vec<Recurso>,
}

/// Legenda oferecida por um addon, ainda não baixada.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oferta {
    pub idioma: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resposta {
    pub fontes: Vec<Fonte>,
    pub legendas: Vec<Oferta>,
}

impl Resposta {
    pub fn juntar(&mut self, outra: Self) {
        for f in outra.fontes {
            if !self.fontes.iter().any(|x| x.url == f.url) {
                self.fontes.push(f);
            }
        }
        for l in outra.legendas {
            if !self.legendas.iter().any(|x| x.url == l.url) {
                self.legendas.push(l);
            }
        }
    }
}

/// O link do manifesto a partir do que foi colado.
fn arrumar(link: &str) -> Option<String> {
    let l = link.trim();
    let l = l
        .strip_prefix("stremio://")
        .map_or(l.to_string(), |r| format!("https://{r}"));
    let servidor = l.strip_prefix("https://").or_else(|| l.strip_prefix("http://"))?;
    if servidor.starts_with('/') || servidor.is_empty() || l.contains(char::is_whitespace) {
        return None;
    }
    if l.contains(MANIFESTO) {
        return Some(l);
    }
    let l = l.trim_end_matches('/');
    let l = l.strip_suffix("/configure").unwrap_or(l);
    Some(format!("{l}{MANIFESTO}"))
}

/// Parte de um endereço, codificada como o Stremio faz.
fn codificar(t: &str) -> String {
    t.bytes()
        .map(|b| match b {
            b'-' | b'_' | b'.' | b'~' => char::from(b).to_string(),
            _ if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Lê o link e devolve o addon pronto para guardar.
pub fn ler(link: &str) -> io::Result<Addon> {
    let url = arrumar(link).ok_or_else(|| falha("cole o link do addon, que termina em manifest.json"))?;
    let t = rede::texto_curto(&url, PRAZO)?;
    let v = serde_json::from_str(&t).map_err(|_| falha("o link não é de um addon do Stremio"))?;
    do_manifesto(url, &v)
}

fn textos(v: &Value) -> Vec<String> {
    let itens = v.as_array().map(Vec::as_slice).unwrap_or_default();
    itens.iter().filter_map(|x| x.as_str().map(String::from)).collect()
}

fn do_manifesto(url: String, v: &Value) -> io::Result<Addon> {
    let nome = v["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
    let (Some(nome), Some(recursos)) = (nome, v["resources"].as_array()) else {
        return Err(falha("o link não é de um addon do Stremio"));
    };
    if v["behaviorHints"]["configurationRequired"] == true {
        return Err(falha(
            "este addon precisa ser configurado antes na página dele; cole o link que ela gerar",
        ));
    }
    let (tipos, prefixos) = (textos(&v["types"]), textos(&v["idPrefixes"]));
    let recursos: Vec<Recurso> = recursos
        .iter()
        .filter_map(|r| {
            // Só com o nome, vale o que o manifesto diz para todos.
            let (nome, t, p) = match r.as_str() {
                Some(n) => (n, &Value::Null, &Value::Null),
                None => (r["name"].as_str()?, &r["types"], &r["idPrefixes"]),
            };
            Some(Recurso {
                nome: nome.into(),
                tipos: if t.is_array() { textos(t) } else { tipos.clone() },
                prefixos: if p.is_array() { textos(p) } else { prefixos.clone() },
            })
        })
        .filter(|r| ["stream", "subtitles"].contains(&r.nome.as_str()))
        .collect();
    let a = Addon {
        url,
        nome: nome.chars().filter(|c| !c.is_control()).take(60).collect(),
        ligado: true,
        adulto: v["behaviorHints"]["adult"] == true,
        recursos,
    };
    if a.oferece().is_empty() {
        return Err(falha("este addon não tem vídeos nem legendas que o SharkTV use"));
    }
    Ok(a)
}

impl Addon {
    fn tem(&self, recurso: &str, tipos: &[&str]) -> bool {
        self.recursos
            .iter()
            .any(|r| r.nome == recurso && r.tipos.iter().any(|t| tipos.contains(&t.as_str())))
    }

    /// Para mostrar nos Ajustes.
    pub fn oferece(&self) -> Vec<&'static str> {
        [
            ("Vídeos", self.tem("stream", &["movie", "series"])),
            ("Legendas", self.tem("subtitles", &["movie", "series"])),
        ]
        .into_iter()
        .filter_map(|(n, sim)| sim.then_some(n))
        .collect()
    }

    pub fn atende(&self, recurso: &str, tipo: &str, id: &str) -> bool {
        self.ligado
            && self.recursos.iter().any(|r| {
                r.nome == recurso
                    && r.tipos.iter().any(|t| t == tipo)
                    && (r.prefixos.is_empty() || r.prefixos.iter().any(|p| id.starts_with(p.as_str())))
            })
    }

    fn endereco(&self, recurso: &str, tipo: &str, id: &str) -> String {
        // O que vier depois do manifesto, como `?chave=…`, vale para todos os pedidos.
        let (base, resto) = self.url.split_once(MANIFESTO).unwrap_or((&self.url, ""));
        format!("{base}/{recurso}/{tipo}/{}.json{resto}", codificar(id))
    }

    fn pedir(&self, recurso: &str, tipo: &str, id: &str) -> io::Result<Value> {
        let t = rede::texto_curto(&self.endereco(recurso, tipo, id), PRAZO)?;
        serde_json::from_str(&t).map_err(|_| falha("o addon respondeu algo que não dá para ler"))
    }

    /// Vídeos e legendas de um título. O que falhar fica de fora.
    pub fn buscar(&self, tipo: &str, id: &str) -> Resposta {
        let mut r = Resposta::default();
        if self.atende("stream", tipo, id)
            && let Ok(v) = self.pedir("stream", tipo, id)
        {
            r.juntar(self.das_fontes(&v, episodio(id)));
        }
        if self.atende("subtitles", tipo, id)
            && let Ok(v) = self.pedir("subtitles", tipo, id)
        {
            r.legendas.extend(ofertas(&v["subtitles"]));
        }
        r
    }

    fn das_fontes(&self, v: &Value, episodio: Option<(u16, u16)>) -> Resposta {
        let mut r = Resposta::default();
        let itens = v["streams"].as_array().map(Vec::as_slice).unwrap_or_default();
        for s in itens.iter().take(MAXIMO_FONTES) {
            let Some(mut f) = endereco_do_video(s, episodio) else {
                continue;
            };
            let t = |c: &str| s[c].as_str().unwrap_or_default();
            let dicas = &s["behaviorHints"];
            let arquivo = dicas["filename"].as_str().unwrap_or_default();
            let tudo = [t("name"), t("title"), t("description"), arquivo].join(" ");
            let altura = altura(&tudo);
            let bytes = dicas["videoSize"].as_u64().or_else(|| tamanho(&tudo));
            (f.altura, f.bytes) = (altura, bytes);
            f.fala = Some(idioma(&tudo));
            f.addon = Some(self.nome.clone());
            f.qualidade = altura.map(|a| format!("{a}p"));
            let detalhes = [
                f.qualidade.clone(),
                (f.fala == Some(Fala::Portugues)).then(|| "Português".into()),
                bytes.map(em_texto),
                eh_torrent(&f.url).then(|| "torrent".into()),
                Some(self.nome.clone()),
            ];
            f.nome = Some(detalhes.into_iter().flatten().collect::<Vec<_>>().join(" · "));
            cabecalhos(&mut f, &dicas["proxyHeaders"]["request"]);
            r.fontes.push(f);
            r.legendas.extend(ofertas(&s["subtitles"]));
        }
        r
    }
}

/// De `tt123:1:2`, a temporada e o episódio.
fn episodio(id: &str) -> Option<(u16, u16)> {
    let mut p = id.rsplit(':');
    let (n, t) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?);
    p.next().map(|_| (t, n))
}

/// Só os tipos que tocam dentro do app. O resto do que o addon manda é ignorado.
fn endereco_do_video(s: &Value, episodio: Option<(u16, u16)>) -> Option<Fonte> {
    if let Some(codigo) = s["infoHash"].as_str() {
        let ajudantes = textos(&s["sources"]);
        let ajudantes: Vec<&str> = ajudantes.iter().filter_map(|a| a.strip_prefix("tracker:")).collect();
        let nome = s["behaviorHints"]["filename"].as_str().unwrap_or_default();
        return torrent::link(codigo, s["fileIdx"].as_u64(), nome, episodio, &ajudantes).map(Fonte::nova);
    }
    let u = s["url"].as_str()?.trim();
    eh_http(u).then(|| Fonte::nova(u))
}

/// Um addon não manda o app abrir arquivos nem pastas de rede.
fn eh_http(u: &str) -> bool {
    (u.starts_with("http://") || u.starts_with("https://")) && !u.contains(char::is_whitespace)
}

fn cabecalhos(f: &mut Fonte, v: &Value) {
    let Some(v) = v.as_object() else { return };
    for (nome, valor) in v {
        let Some(valor) = valor.as_str() else { continue };
        let vale = |t: &str| !t.is_empty() && t.bytes().all(|b| (0x20..0x7f).contains(&b));
        let certo = nome.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !certo || !vale(nome) || !vale(valor) {
            continue;
        }
        match nome.to_ascii_lowercase().as_str() {
            "referer" => f.referer = Some(valor.into()),
            "user-agent" => f.agente = Some(valor.into()),
            // Estes são do próprio pedido.
            "host" | "range" | "connection" | "content-length" | "transfer-encoding" | "accept-encoding" => {}
            _ => f.cabecalhos.push((nome.clone(), valor.into())),
        }
    }
}

fn ofertas(v: &Value) -> Vec<Oferta> {
    let itens = v.as_array().map(Vec::as_slice).unwrap_or_default();
    itens
        .iter()
        .filter_map(|l| {
            let url = l["url"].as_str().filter(|u| eh_http(u))?;
            Some(Oferta {
                idioma: nome_do_idioma(l["lang"].as_str().unwrap_or_default()),
                url: url.into(),
            })
        })
        .take(MAXIMO_LEGENDAS)
        .collect()
}

const PORTUGUES_BR: &str = "Português (Brasil)";
/// Os primeiros do menu.
const PRIMEIROS: [&str; 4] = [PORTUGUES_BR, "Português", "Inglês", "Espanhol"];

fn nome_do_idioma(l: &str) -> String {
    let c = l.trim().to_lowercase().replace('_', "-");
    match c.as_str() {
        "pob" | "pb" | "pt-br" | "ptbr" => PORTUGUES_BR,
        "por" | "pt" | "pt-pt" => "Português",
        "eng" | "en" | "en-us" | "en-gb" => "Inglês",
        "spa" | "es" | "es-es" | "es-la" | "es-mx" | "spl" => "Espanhol",
        "fre" | "fra" | "fr" => "Francês",
        "ita" | "it" => "Italiano",
        "ger" | "deu" | "de" => "Alemão",
        "jpn" | "ja" => "Japonês",
        "kor" | "ko" => "Coreano",
        "chi" | "zho" | "zh" | "zht" | "zhe" => "Chinês",
        "rus" | "ru" => "Russo",
        "ara" | "ar" => "Árabe",
        "dut" | "nld" | "nl" => "Holandês",
        "pol" | "pl" => "Polonês",
        "tur" | "tr" => "Turco",
        "swe" | "sv" => "Sueco",
        "nor" | "nb" | "no" => "Norueguês",
        "dan" | "da" => "Dinamarquês",
        "fin" | "fi" => "Finlandês",
        "gre" | "ell" | "el" => "Grego",
        "heb" | "he" => "Hebraico",
        "hun" | "hu" => "Húngaro",
        "cze" | "ces" | "cs" => "Tcheco",
        "rum" | "ron" | "ro" => "Romeno",
        "ukr" | "uk" => "Ucraniano",
        "" => "Sem idioma",
        _ => return l.trim().chars().filter(|c| !c.is_control()).take(24).collect(),
    }
    .into()
}

/// As legendas por idioma, com o português na frente, e no máximo `cada` de cada um.
pub fn por_idioma(v: &[Oferta], cada: usize) -> Vec<(String, Vec<Oferta>)> {
    let mut saida: Vec<(String, Vec<Oferta>)> = Vec::new();
    for l in v {
        match saida.iter_mut().find(|g| g.0 == l.idioma) {
            Some(g) if g.1.len() < cada => g.1.push(l.clone()),
            Some(_) => {}
            None => saida.push((l.idioma.clone(), vec![l.clone()])),
        }
    }
    let lugar = |n: &str| PRIMEIROS.iter().position(|p| *p == n).unwrap_or(PRIMEIROS.len());
    saida.sort_by(|a, b| (lugar(&a.0), &a.0).cmp(&(lugar(&b.0), &b.0)));
    saida
}

/// O código do IMDb no catálogo público do Stremio, que também conhece os nomes em português.
///
/// `certo` só aceita o mesmo nome; sem ele, basta ser o primeiro resultado, do mesmo ano.
pub fn codigo_pelo_nome(nome: &str, ano: &str, serie: bool, certo: bool) -> Option<String> {
    let tipo = if serie { "series" } else { "movie" };
    let url = format!(
        "https://v3-cinemeta.strem.io/catalog/{tipo}/top/search={}.json",
        codificar(sem_ano(nome))
    );
    let v = serde_json::from_str(&rede::texto_curto(&url, Duration::from_secs(4)).ok()?).ok()?;
    escolher_codigo(&v, nome, ano, certo)
}

/// Tira o ano entre parênteses do fim do nome.
fn sem_ano(nome: &str) -> &str {
    let n = nome.trim();
    match n.rsplit_once('(') {
        Some((a, b)) if b.len() == 5 && b[..4].bytes().all(|c| c.is_ascii_digit()) && !a.trim().is_empty() => a.trim(),
        _ => n,
    }
}

fn escolher_codigo(v: &Value, nome: &str, ano: &str, certo: bool) -> Option<String> {
    let quer = normalizar(sem_ano(nome));
    let ano: Option<i32> = ano.get(..4).and_then(|a| a.parse().ok());
    let itens = v["metas"].as_array()?;
    let achado = itens.iter().take(if certo { 10 } else { 1 }).find(|m| {
        let dele = m["releaseInfo"].as_str().and_then(|a| a.get(..4)?.parse::<i32>().ok());
        let mesmo_nome = m["name"].as_str().is_some_and(|n| normalizar(n) == quer);
        match (ano, dele) {
            (Some(a), Some(b)) => a.abs_diff(b) <= 1 && (mesmo_nome || !certo),
            // Sem ano para conferir, só o nome igual serve.
            _ => mesmo_nome,
        }
    })?;
    let id = achado["id"].as_str()?;
    let numero = id.strip_prefix("tt")?;
    (numero.len() >= 5 && numero.bytes().all(|b| b.is_ascii_digit())).then(|| id.into())
}

/// O som anunciado pelo addon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fala {
    /// Dublado, ou com os dois sons.
    Portugues,
    /// Dublado, sem o som original.
    SoPortugues,
    /// Original, ou o addon não disse.
    Outra,
}

fn palavras(t: &str) -> Vec<String> {
    t.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect()
}

fn altura(t: &str) -> Option<u32> {
    let p = palavras(t);
    let tem = |v: &[&str]| p.iter().any(|x| v.contains(&x.as_str()));
    // Gravado no cinema: o número anunciado não diz nada.
    if tem(&["cam", "camrip", "hdcam", "telesync", "hdts", "telecine"]) {
        return Some(240);
    }
    // `1600p` ou `1920x800`: qualquer medida, não só as comuns.
    let medida = |x: &String| {
        if let Some((l, a)) = x.split_once('x') {
            let (l, a) = (l.parse().ok()?, a.parse().ok()?);
            return ((200..=16_384).contains(&l) && (100..=16_384).contains(&a)).then(|| qualidade(l, a));
        }
        let n: u32 = x.strip_suffix(['p', 'i'])?.parse().ok()?;
        (144..=8_640).contains(&n).then(|| qualidade(n, n))
    };
    if let Some(a) = p.iter().filter_map(medida).max() {
        return Some(a);
    }
    for (a, nomes) in [
        (4320, &["4320", "8k"][..]),
        (2160, &["2160", "4k", "uhd"]),
        (1440, &["1440", "2k", "qhd"]),
        (1080, &["1080", "fhd", "fullhd"]),
        (720, &["720", "hd"]),
        (480, &["480", "sd"]),
    ] {
        if tem(nomes) {
            return Some(a);
        }
    }
    None
}

fn idioma(t: &str) -> Fala {
    let p = palavras(t);
    let tem = |v: &[&str]| p.iter().any(|x| v.contains(&x.as_str()));
    let brasil = t.contains("🇧🇷") || p.windows(2).any(|j| j[0] == "pt" && j[1] == "br") || tem(&["ptbr"]);
    let dois = tem(&["dual", "multi"]);
    let legendado = tem(&["legendado", "legendada", "leg"]);
    if tem(&["dublado", "dublada", "dub"]) && !dois && (brasil || !tem(&["dub"])) {
        Fala::SoPortugues
    } else if !legendado && (brasil || tem(&["português", "portugues", "portuguese", "dublado", "dublada"])) {
        Fala::Portugues
    } else {
        Fala::Outra
    }
}

/// Como `2.1 GB` no meio do texto.
fn tamanho(t: &str) -> Option<u64> {
    let t = t.to_lowercase();
    for (nome, vezes) in [("gb", 1e9), ("gib", 1e9), ("mb", 1e6), ("mib", 1e6)] {
        for (i, _) in t.match_indices(nome) {
            let antes = t[..i].trim_end();
            let n = antes
                .rfind(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
                .map_or(antes, |p| &antes[p..])
                .trim_start_matches(|c: char| !c.is_ascii_digit())
                .replace(',', ".");
            if let Ok(n) = n.parse::<f64>()
                && n > 0.0
            {
                return Some((n * vezes) as u64);
            }
        }
    }
    None
}

fn em_texto(b: u64) -> String {
    if b >= 1_000_000_000 {
        format!("{:.1} GB", b as f64 / 1e9).replace('.', ",")
    } else {
        format!("{} MB", b / 1_000_000)
    }
}

/// Junta as fontes da lista às dos addons, da que deve tocar primeiro à última reserva.
///
/// Dublado ou legendado, como o usuário escolheu, vale mais que a qualidade; depois vem a maior
/// imagem até o limite. A lista não diz a qualidade dela, então um link direto em 1080p passa na
/// frente e o resto fica de reserva. Um torrent nunca passa na frente de um link da lista ou de um
/// direto com essa qualidade.
pub fn ordenar(da_lista: Vec<Fonte>, dos_addons: Vec<Fonte>, versao: &str, limite: u32) -> Vec<Fonte> {
    let quer = limite.min(1080);
    let lugar = |f: &Fonte| {
        let torrent = eh_torrent(&f.url);
        let boa = f.altura.is_some_and(|a| a >= quer && a <= limite);
        let grupo = if f.addon.is_none() {
            if f.nome.as_deref() == Some(versao) { 1 } else { 5 }
        } else if f.altura.is_some_and(|a| a > limite) {
            7
        } else if f.altura == Some(240) || torrent && f.bytes.is_some_and(|b| b > torrent::maximo()) {
            8
        } else {
            let serve = match versao {
                "Dublado" => f.fala != Some(Fala::Outra),
                _ => f.fala != Some(Fala::SoPortugues),
            };
            match (serve, boa) {
                (true, true) if !torrent => 0,
                (true, true) => 2,
                (true, false) => 3,
                (false, _) => 6,
            }
        };
        // Acima do limite, a menor; no resto, a maior.
        let a = i64::from(f.altura.unwrap_or(0));
        (grupo, Reverse(if grupo == 7 { -a } else { a }), torrent)
    };
    let mut v: Vec<Fonte> = da_lista.into_iter().chain(dos_addons).collect();
    v.sort_by_key(lugar);
    v
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    fn addon() -> Addon {
        let v = json!({"id": "x", "name": "Meu addon", "types": ["movie", "series"], "idPrefixes": ["tt"],
            "resources": ["stream", {"name": "subtitles", "types": ["movie"]}, "catalog"]});
        do_manifesto("https://ex.com/chave/manifest.json?a=1".into(), &v).unwrap()
    }

    #[test]
    fn arruma_o_link() {
        let certo = Some("https://ex.com/a/manifest.json".to_string());
        for l in [
            "https://ex.com/a/manifest.json",
            " stremio://ex.com/a/manifest.json ",
            "https://ex.com/a/configure",
            "https://ex.com/a/",
        ] {
            assert_eq!(arrumar(l), certo, "{l}");
        }
        for l in [
            "",
            "ex.com",
            "file:///c:/a/manifest.json",
            "https://",
            "https:///a",
            "\\\\a\\b",
        ] {
            assert_eq!(arrumar(l), None, "{l}");
        }
    }

    #[test]
    fn manifesto_diz_o_que_oferece() {
        let a = addon();
        assert_eq!(a.oferece(), ["Vídeos", "Legendas"]);
        assert!(a.atende("stream", "series", "tt1:1:2"));
        assert!(!a.atende("subtitles", "series", "tt1:1:2"));
        assert!(!a.atende("stream", "movie", "kitsu:1"));
        assert_eq!(
            a.endereco("stream", "series", "tt1:1:2"),
            "https://ex.com/chave/stream/series/tt1%3A1%3A2.json?a=1"
        );
        let nega = |v| do_manifesto("https://ex.com/manifest.json".into(), &v).is_err();
        assert!(nega(json!({"a": 1})));
        assert!(nega(
            json!({"name": "Só catálogo", "resources": ["catalog"], "types": ["movie"]})
        ));
        assert!(nega(json!({"name": "x", "resources": ["stream"], "types": ["movie"],
            "behaviorHints": {"configurationRequired": true}})));
    }

    #[test]
    fn so_o_que_toca_no_app() {
        let v = json!({"streams": [
            {"url": "https://v.com/a.mkv", "name": "Ex 1080p", "title": "Filme Dual PT-BR 💾 2.1 GB",
             "behaviorHints": {"proxyHeaders": {"request": {"Referer": "https://v.com/", "Cookie": "a=1",
                "Host": "outro", "X-Ruim": "a\r\nb"}}},
             "subtitles": [{"url": "https://v.com/a.srt", "lang": "pob"}]},
            {"ytId": "abc"}, {"externalUrl": "https://site.com"}, {"url": "file:C:/a.mp4"},
            {"url": "\\\\servidor\\a.mp4"}, 7, {"url": 3}
        ]});
        let r = addon().das_fontes(&v, None);
        assert_eq!(r.fontes.len(), 1);
        let f = &r.fontes[0];
        assert_eq!(f.nome.as_deref(), Some("1080p · Português · 2,1 GB · Meu addon"));
        assert_eq!(f.referer.as_deref(), Some("https://v.com/"));
        assert_eq!(f.cabecalhos, [("Cookie".to_string(), "a=1".to_string())]);
        assert_eq!(r.legendas[0].idioma, PORTUGUES_BR);
    }

    #[test]
    fn torrent_so_sem_link_direto_bom() {
        let codigo = "08ada5a7a6183aae1e09d831df6748d566095a10";
        let v = json!({"streams": [
            {"infoHash": codigo, "fileIdx": 2, "name": "1080p", "title": "Dublado 💾 2 GB",
             "sources": ["tracker:udp://a.b:80/announce", "dht:x"]},
            {"infoHash": codigo, "fileIdx": 3, "name": "1080p", "title": "Dublado 💾 20 GB"},
            {"infoHash": "ruim"},
            {"url": "https://v.com/720.mp4", "name": "720p", "title": "Dublado"}]});
        let mut r = addon().das_fontes(&v, episodio("tt1:1:2")).fontes;
        assert_eq!(r.len(), 3);
        assert!(r[0].url.contains("&so=2&x.ep=1x2&tr=udp"), "{}", r[0].url);
        assert_eq!(r[0].nome.as_deref(), Some("1080p · 2,0 GB · torrent · Meu addon"));
        let ordem = |r: &[Fonte]| {
            let lista = Fonte {
                nome: Some("Dublado".into()),
                ..Fonte::nova("https://l/")
            };
            let v = ordenar(vec![lista], r.to_vec(), "Dublado", 1080);
            v.iter().map(|f| f.url[..9].to_string()).collect::<Vec<_>>()
        };
        assert_eq!(ordem(&r), ["https://l", "magnet:?x", "https://v", "magnet:?x"]);
        r[2].altura = Some(1080);
        assert_eq!(ordem(&r), ["https://v", "https://l", "magnet:?x", "magnet:?x"]);
        assert_eq!(episodio("tt1234567"), None);
    }

    #[test]
    fn le_qualidade_som_e_tamanho() {
        assert_eq!(altura("Filme.2020.2160p.WEB"), Some(2160));
        assert_eq!(altura("Filme HDCAM 1080p"), Some(240));
        for (nome, linhas) in [
            ("Filme 8K HDR", 4320),
            ("Filme 4320p", 4320),
            ("Filme 4K", 2160),
            ("Filme 3840x1600 HEVC", 2160),
            ("Filme 1440p HD", 1440),
            ("Filme.1600p", 1440),
            ("Filme 1920x800", 1080),
            ("Filme 1080i", 1080),
            ("Filme HD", 720),
        ] {
            assert_eq!(altura(nome), Some(linhas), "{nome}");
        }
        assert_eq!(altura("Série 1x07"), None);
        assert_eq!(altura("Hdmi"), None);
        assert_eq!(idioma("Filme Dublado 1080p"), Fala::SoPortugues);
        assert_eq!(idioma("Filme Dual Áudio Dublado"), Fala::Portugues);
        assert_eq!(idioma("Movie English Dub"), Fala::Outra);
        assert_eq!(idioma("Filme 1080p Legendado PT-BR"), Fala::Outra);
        assert_eq!(tamanho("👤 12 💾 850 MB ⚙️ x"), Some(850_000_000));
        assert_eq!(tamanho("1,5GB"), Some(1_500_000_000));
        assert_eq!(tamanho("GB sem número"), None);
    }

    #[test]
    fn ordem_das_fontes() {
        let lista = |v: &str| Fonte {
            nome: Some(v.into()),
            ..Fonte::nova(format!("https://l/{v}"))
        };
        let extra = |n: &str, a, fala| Fonte {
            altura: a,
            fala: Some(fala),
            addon: Some("x".into()),
            ..Fonte::nova(n)
        };
        let addons = vec![
            extra("4k", Some(2160), Fala::Portugues),
            extra("cam", Some(240), Fala::Portugues),
            extra("ingles", Some(1080), Fala::Outra),
            extra("hd", Some(720), Fala::Portugues),
            extra("cheia", Some(1080), Fala::SoPortugues),
        ];
        let ordem = |versao: &str, limite| {
            ordenar(
                vec![lista("Dublado"), lista("Legendado")],
                addons.clone(),
                versao,
                limite,
            )
            .into_iter()
            .map(|f| f.url.trim_start_matches("https://l/").to_string())
            .collect::<Vec<_>>()
            .join(" ")
        };
        assert_eq!(ordem("Dublado", 1080), "cheia Dublado hd Legendado ingles 4k cam");
        assert_eq!(ordem("Dublado", 4320), "4k cheia Dublado hd Legendado ingles cam");
        assert_eq!(ordem("Dublado", 720), "hd Dublado Legendado ingles cheia 4k cam");
        assert_eq!(ordem("Legendado", 1080), "ingles Legendado hd Dublado cheia 4k cam");
    }

    #[test]
    fn codigo_so_com_nome_ou_ano_certo() {
        let v = json!({"metas": [
            {"id": "tt0068646", "name": "The Godfather", "releaseInfo": "1972"},
            {"id": "tt0903747", "name": "Breaking Bad", "releaseInfo": "2008–2013"}]});
        let e = |n: &str, a: &str, certo| escolher_codigo(&v, n, a, certo);
        assert_eq!(e("O Poderoso Chefão (1972)", "1972", true), None);
        assert_eq!(
            e("O Poderoso Chefão (1972)", "1972", false).as_deref(),
            Some("tt0068646")
        );
        assert_eq!(e("O Poderoso Chefão", "", false), None);
        assert_eq!(e("Breaking bad", "", true).as_deref(), Some("tt0903747"));
        assert_eq!(e("Breaking bad", "1990", true), None);
        assert_eq!(sem_ano("1917"), "1917");
        assert_eq!(sem_ano("Filme (é 12)"), "Filme (é 12)");
    }

    #[test]
    fn portugues_vem_primeiro() {
        let o = |i: &str, n: u32| Oferta {
            idioma: nome_do_idioma(i),
            url: format!("https://l/{i}{n}"),
        };
        let g = por_idioma(&[o("ara", 1), o("eng", 1), o("pob", 1), o("pob", 2), o("pob", 3)], 2);
        let nomes: Vec<_> = g.iter().map(|g| (g.0.as_str(), g.1.len())).collect();
        assert_eq!(nomes, [(PORTUGUES_BR, 2), ("Inglês", 1), ("Árabe", 1)]);
    }
}
