//! Leitura dos formatos de lista: Saimo (canais e acervo), M3U e Xtream.

pub mod acervo;
pub mod catalogo;
pub mod classificar;
pub mod guia;
pub mod m3u;
pub mod xtream;

use crate::addons::Fala;
use serde::{Deserialize, Serialize};

/// Um endereço de vídeo com o que o servidor dele exige.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fonte {
    pub url: String,
    pub nome: Option<String>,
    pub qualidade: Option<String>,
    pub referer: Option<String>,
    pub agente: Option<String>,
    /// Par ClearKey `KID:CHAVE`.
    pub chave: Option<String>,
    /// Outros cabeçalhos pedidos por um addon.
    #[serde(default)]
    pub cabecalhos: Vec<(String, String)>,
    /// Nome do addon que trouxe a fonte; ausente nas da lista.
    #[serde(default)]
    pub addon: Option<String>,
    #[serde(default)]
    pub bytes: Option<u64>,
    #[serde(default)]
    pub altura: Option<u32>,
    #[serde(default)]
    pub fala: Option<Fala>,
}

impl Fonte {
    pub fn nova(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Canal {
    pub nome: String,
    pub categoria: String,
    pub logo: Option<String>,
    pub fontes: Vec<Fonte>,
}

/// Tira o acento de uma letra, sempre um caractere para um caractere.
/// Qualidade comum (1080, 2160…) de uma imagem de qualquer formato. Vale a largura ou a altura, porque
/// filmes largos vêm sem as faixas pretas; uma medida fora do padrão conta como a comum logo abaixo.
pub fn qualidade(l: u32, a: u32) -> u32 {
    let (l, a) = (l.max(a), l.min(a));
    let n = a.max((u64::from(l) * 9 / 16) as u32);
    // 1088 é 1080 com sobra, e 1036 é 1080 cortado.
    let folga = n.saturating_add(n / 20);
    [4320, 2160, 1440, 1080, 720, 576, 480, 360, 240]
        .into_iter()
        .find(|p| *p <= folga)
        .unwrap_or(n)
}

pub fn sem_acento(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        'ý' | 'ÿ' => 'y',
        _ => c,
    }
}

/// Minúscula sem acento, preservando a quantidade de caracteres.
pub fn dobrar(c: char) -> char {
    let mut minusculas = c.to_lowercase();
    match (minusculas.next(), minusculas.next()) {
        (Some(m), None) => sem_acento(m),
        _ => c,
    }
}

/// Nome normalizado do formato Saimo: minúsculas, sem acento, só letras e números.
pub fn normalizar(texto: &str) -> String {
    let mut saida = String::with_capacity(texto.len());
    for c in texto.chars().map(dobrar) {
        if c.is_alphanumeric() {
            saida.push(c);
        } else if !saida.is_empty() && !saida.ends_with(' ') {
            saida.push(' ');
        }
    }
    if saida.ends_with(' ') {
        saida.pop();
    }
    saida
}

/// Chave que junta canais iguais: nome normalizado sem a palavra "HD".
pub fn chave_canal(nome: &str) -> String {
    let n = normalizar(nome);
    let sem_hd: Vec<&str> = n.split(' ').filter(|p| *p != "hd").collect();
    if sem_hd.is_empty() { n } else { sem_hd.join(" ") }
}

/// Letra do acervo: `A`–`Z` ou `#`.
pub fn letra(titulo: &str) -> char {
    match titulo.trim_start().chars().next().map(dobrar) {
        Some(c) if c.is_ascii_lowercase() => c.to_ascii_uppercase(),
        _ => '#',
    }
}

pub(crate) fn eh_http(url: &str) -> bool {
    let inicio = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    inicio.starts_with("http://") || inicio.starts_with("https://")
}

pub(crate) fn opcional(texto: &str) -> Option<String> {
    let t = texto.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// Linhas úteis: sem BOM, sem `\r`, sem vazias.
pub(crate) fn linhas(texto: &str) -> impl Iterator<Item = &str> {
    texto
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty())
}

pub fn eh_adulto(grupo: &str, nome: &str) -> bool {
    let junto = normalizar(&format!("{grupo} {nome}"));
    if junto.contains("adult swim") {
        return false;
    }
    junto
        .split(' ')
        .any(|p| matches!(p, "adulto" | "adultos" | "adult" | "xxx" | "18" | "porn" | "sexy"))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn normaliza_como_o_documento() {
        assert_eq!(normalizar("A&E"), "a e");
        assert_eq!(normalizar("Globo Rio de Janeiro"), "globo rio de janeiro");
        assert_eq!(chave_canal("GLOBO HD"), "globo");
        assert_eq!(letra("Éramos Seis"), 'E');
        assert_eq!(letra("300"), '#');
    }
}
