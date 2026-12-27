//! Legendas da internet, pelo SubDL, com a chave gratuita do próprio usuário.

use crate::notas::codificar;
use crate::player::{Fala, ler_falas};
use crate::rede::{self, falha};
use serde::Deserialize;
use std::io::{self, Read};

/// O maior arquivo aceito, já aberto.
const MAXIMO: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Achada {
    /// Nome da versão do vídeo para a qual ela foi feita.
    pub nome: String,
    pub lingua: &'static str,
    caminho: String,
}

/// De qual filme ou episódio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pedido {
    pub tmdb: Option<u32>,
    pub nome: String,
    pub episodio: Option<(u16, u16)>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Resposta {
    subtitles: Vec<Item>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Item {
    release_name: Option<String>,
    name: Option<String>,
    language: Option<String>,
    lang: Option<String>,
    url: Option<String>,
    episode: Option<u16>,
    episode_from: Option<u16>,
    episode_end: Option<u16>,
}

/// Em português primeiro. Demora: fora da thread da janela.
pub fn buscar(p: &Pedido, chave: &str) -> io::Result<Vec<Achada>> {
    let mut url = format!(
        "https://api.subdl.com/api/v1/subtitles?api_key={}&languages=BR_PT,PT,EN&subs_per_page=30&type={}",
        codificar(chave.trim()),
        if p.episodio.is_some() { "tv" } else { "movie" }
    );
    match p.tmdb {
        Some(c) => url.push_str(&format!("&tmdb_id={c}")),
        None => url.push_str(&format!("&film_name={}", codificar(&sem_sinais(&p.nome)))),
    }
    if let Some((t, e)) = p.episodio {
        url.push_str(&format!("&season_number={t}&episode_number={e}"));
    }
    let t = rede::texto(&url).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound if e.to_string().ends_with("403") => {
            falha("o SubDL não aceitou a chave guardada em Ajustes")
        }
        // O erro de rede não pode levar o endereço, que tem a chave.
        _ => falha("o SubDL não respondeu"),
    })?;
    Ok(ler(&t, p.episodio))
}

/// O SubDL recusa a busca inteira se o nome tiver um destes sinais.
fn sem_sinais(t: &str) -> String {
    let limpo = t.replace(['\'', '"', '<', '>', '{', '}', '[', ']', ';', '\\', '/'], " ");
    limpo.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ler(t: &str, episodio: Option<(u16, u16)>) -> Vec<Achada> {
    let r: Resposta = serde_json::from_str(t).unwrap_or_default();
    let mut v: Vec<Achada> = r
        .subtitles
        .into_iter()
        .filter(|i| match (episodio, i.episode, i.episode_from.zip(i.episode_end)) {
            (Some((_, e)), _, Some((a, b))) if a > 0 && b >= a => (a..=b).contains(&e),
            (Some((_, e)), Some(x), _) if x > 0 => x == e,
            _ => true,
        })
        .filter_map(|i| {
            let caminho = i.url.filter(|u| u.starts_with("/subtitle/") && !u.contains(".."))?;
            let codigo = i.language.or(i.lang).unwrap_or_default().to_uppercase();
            let lingua = match codigo.as_str() {
                "BR_PT" | "PT_BR" | "PT-BR" | "BRAZILIAN PORTUGUESE" | "BRAZILLIAN PORTUGUESE" => "Português (Brasil)",
                "PT" | "PORTUGUESE" => "Português (Portugal)",
                _ => "Inglês",
            };
            Some(Achada {
                nome: i
                    .release_name
                    .or(i.name)
                    .filter(|n| !n.is_empty())
                    .unwrap_or("Sem nome".into()),
                lingua,
                caminho,
            })
        })
        .collect();
    v.sort_by_key(|a| {
        ["Português (Brasil)", "Português (Portugal)", "Inglês"]
            .iter()
            .position(|l| *l == a.lingua)
    });
    v.dedup_by(|a, b| (a.lingua, &a.nome) == (b.lingua, &b.nome));
    v
}

pub fn baixar(a: &Achada, episodio: Option<(u16, u16)>, chave: &str) -> io::Result<Vec<Fala>> {
    let url = format!("https://dl.subdl.com{}?api_key={}", a.caminho, codificar(chave.trim()));
    let mut b = Vec::new();
    // Aqui também, o erro não pode levar o endereço.
    rede::abrir(&crate::formato::Fonte::nova(url), None)
        .and_then(|r| r.corpo.take(MAXIMO).read_to_end(&mut b))
        .map_err(|_| falha("o SubDL não entregou o arquivo"))?;
    abrir(&b, episodio)
}

/// Legenda guardada no computador.
pub fn do_arquivo(caminho: &std::path::Path, episodio: Option<(u16, u16)>) -> io::Result<Vec<Fala>> {
    let mut b = Vec::new();
    std::fs::File::open(caminho)?.take(MAXIMO).read_to_end(&mut b)?;
    abrir(&b, episodio)
}

/// Falas de um `.srt` ou `.vtt`, ou de um zip com eles.
pub fn abrir(b: &[u8], episodio: Option<(u16, u16)>) -> io::Result<Vec<Fala>> {
    let dentro = if b.starts_with(b"PK") {
        do_zip(b, episodio)?
    } else {
        b.to_vec()
    };
    let v = ler_falas(&em_texto(&dentro));
    if v.is_empty() {
        return Err(falha("o arquivo não tem falas em um formato conhecido"));
    }
    Ok(v)
}

/// Muitas legendas brasileiras ainda vêm em Windows-1252.
fn em_texto(b: &[u8]) -> String {
    let par = |f: fn([u8; 2]) -> u16| {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| f([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    };
    match b {
        [0xFF, 0xFE, ..] => return par(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => return par(u16::from_be_bytes),
        _ => {}
    }
    match std::str::from_utf8(b) {
        Ok(t) => t.trim_start_matches('\u{feff}').to_string(),
        Err(_) => b
            .iter()
            .map(|&c| match c {
                0x80 => '€',
                0x85 => '…',
                0x91 => '‘',
                0x92 => '’',
                0x93 => '“',
                0x94 => '”',
                0x96 => '–',
                0x97 => '—',
                _ => char::from(c),
            })
            .collect(),
    }
}

/// Tira do zip a legenda do episódio; sem reconhecer o número, a primeira.
fn do_zip(b: &[u8], episodio: Option<(u16, u16)>) -> io::Result<Vec<u8>> {
    let ruim = || falha("o arquivo da legenda está estragado");
    let u16_em = |p: usize| b.get(p..p + 2).map(|v| usize::from(u16::from_le_bytes([v[0], v[1]])));
    let u32_em = |p: usize| {
        b.get(p..p + 4)
            .map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]) as usize)
    };
    // O índice fica no fim, depois de um comentário de até 64 KB.
    let fim = b.windows(4).rposition(|j| j == b"PK\x05\x06").ok_or_else(ruim)?;
    let quantos = u16_em(fim + 10).ok_or_else(ruim)?;
    let mut p = u32_em(fim + 16).ok_or_else(ruim)?;
    let mut achados: Vec<(String, usize, usize, usize)> = Vec::new();
    for _ in 0..quantos {
        if b.get(p..p + 4) != Some(b"PK\x01\x02") {
            break;
        }
        let campos = (
            u16_em(p + 10),
            u32_em(p + 20),
            u16_em(p + 28),
            u16_em(p + 30),
            u16_em(p + 32),
            u32_em(p + 42),
        );
        let (Some(modo), Some(tamanho), Some(n), Some(extra), Some(nota), Some(onde)) = campos else {
            break;
        };
        let nome = String::from_utf8_lossy(b.get(p + 46..p + 46 + n).ok_or_else(ruim)?).to_lowercase();
        if nome.ends_with(".srt") || nome.ends_with(".vtt") {
            achados.push((nome, modo, tamanho, onde));
        }
        p += 46 + n + extra + nota;
    }
    let deste = |nome: &str| episodio.is_some_and(|(t, e)| eh_do_episodio(nome, t, e));
    let (_, modo, tamanho, onde) = achados
        .iter()
        .find(|a| deste(&a.0))
        // Um pacote da temporada sem o episódio não serve: mostraria as falas de outro.
        .or(achados.first().filter(|_| episodio.is_none() || achados.len() == 1))
        .ok_or_else(|| falha("não há legenda deste episódio no arquivo"))?;
    let inicio = onde + 30 + u16_em(onde + 26).ok_or_else(ruim)? + u16_em(onde + 28).ok_or_else(ruim)?;
    let corpo = b.get(inicio..inicio + tamanho).ok_or_else(ruim)?;
    let mut v = Vec::new();
    match modo {
        0 => v.extend(corpo),
        8 => {
            _ = flate2::read::DeflateDecoder::new(corpo)
                .take(MAXIMO)
                .read_to_end(&mut v)?
        }
        _ => return Err(ruim()),
    }
    Ok(v)
}

/// `s01e02`, `1x02`.
fn eh_do_episodio(nome: &str, temporada: u16, episodio: u16) -> bool {
    let numero = |t: &str| -> Option<u16> {
        let n: String = t.chars().take_while(char::is_ascii_digit).collect();
        n.parse().ok()
    };
    nome.match_indices(['e', 'x']).any(|(i, _)| {
        let antes = &nome[..i];
        let digitos = antes.len() - antes.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        digitos > 0
            && antes[antes.len() - digitos..].parse() == Ok(temporada)
            && numero(&nome[i + 1..]) == Some(episodio)
    })
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::io::Write;

    /// Um zip com um arquivo sem compressão e outro comprimido.
    fn zip(arquivos: &[(&str, &str, bool)]) -> Vec<u8> {
        let (mut b, mut indice) = (Vec::new(), Vec::new());
        for (nome, texto, comprimido) in arquivos {
            let corpo = if *comprimido {
                let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                z.write_all(texto.as_bytes()).unwrap();
                z.finish().unwrap()
            } else {
                texto.as_bytes().to_vec()
            };
            let onde = b.len() as u32;
            let modo = if *comprimido { 8u16 } else { 0 };
            let comum = |v: &mut Vec<u8>| {
                v.extend([20, 0, 0, 0]);
                v.extend(modo.to_le_bytes());
                v.extend([0; 8]);
                v.extend((corpo.len() as u32).to_le_bytes());
                v.extend((texto.len() as u32).to_le_bytes());
                v.extend((nome.len() as u16).to_le_bytes());
                v.extend([0, 0]);
            };
            b.extend(b"PK\x03\x04");
            comum(&mut b);
            b.extend(nome.as_bytes());
            b.extend(&corpo);
            indice.extend(b"PK\x01\x02\x14\x00");
            comum(&mut indice);
            indice.extend([0; 10]);
            indice.extend(onde.to_le_bytes());
            indice.extend(nome.as_bytes());
        }
        let onde = b.len() as u32;
        b.extend(&indice);
        b.extend(b"PK\x05\x06\0\0\0\0");
        b.extend((arquivos.len() as u16).to_le_bytes());
        b.extend((arquivos.len() as u16).to_le_bytes());
        b.extend((indice.len() as u32).to_le_bytes());
        b.extend(onde.to_le_bytes());
        b.extend([0, 0]);
        b
    }

    #[test]
    fn tira_a_legenda_certa_do_zip() {
        let srt = |t: &str| format!("1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>{t}</i>\r\n\r\n");
        let (um, dois) = (srt("um"), srt("dois"));
        let z = zip(&[
            ("leia.txt", "x", false),
            ("Serie.S01E01.srt", &um, false),
            ("Serie.S01E02.srt", &dois, true),
        ]);
        assert_eq!(abrir(&z, Some((1, 2))).unwrap()[0].texto, "dois");
        assert_eq!(abrir(&z, None).unwrap()[0].texto, "um");
        assert!(abrir(&z, Some((1, 3))).is_err());
        assert!(abrir(&z[..60], None).is_err());
        assert!(abrir(b"nada", None).is_err());
        // Windows-1252.
        let v = abrir(b"1\n00:00:01,000 --> 00:00:02,000\nA\xE7\xE3o\n", None).unwrap();
        assert_eq!((v.len(), v[0].texto.as_str()), (1, "Ação"));
        assert!(eh_do_episodio("nome.1x07.720p.srt", 1, 7) && !eh_do_episodio("s02e07", 1, 7));
    }

    #[test]
    fn nome_aceito_na_busca() {
        assert_eq!(sem_sinais("D'Artagnan: [Parte 1]/2"), "D Artagnan: Parte 1 2");
    }

    #[test]
    fn em_portugues_primeiro() {
        let t = r#"{"status":true,"subtitles":[
            {"release_name":"B","language":"EN","url":"/subtitle/1-2.zip"},
            {"release_name":"A","language":"BR_PT","url":"/subtitle/3-4.zip","episode":2},
            {"release_name":"C","language":"BR_PT","url":"/subtitle/5-6.zip","episode":3},
            {"release_name":"D","language":"PT","url":"https://outro/x.zip"}]}"#;
        let v = ler(t, Some((1, 2)));
        assert_eq!(v.iter().map(|a| a.nome.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(v[0].lingua, "Português (Brasil)");
    }
}
