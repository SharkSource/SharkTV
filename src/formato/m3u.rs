//! Leitor de M3U: EXTINF, EXTGRP, EXTVLCOPT, KODIPROP e cabeçalhos depois do `|`.

use super::*;
use std::collections::HashMap;

/// Uma entrada da lista, na ordem do arquivo e ainda sem juntar repetidos.
#[derive(Clone, Debug, Default)]
pub struct Entrada {
    pub nome: String,
    pub id: String,
    pub tipo: String,
    pub grupo: Option<String>,
    pub logo: Option<String>,
    pub fonte: Fonte,
}

pub fn ler_entradas(texto: &str) -> Vec<Entrada> {
    let mut saida = Vec::new();
    let mut atual = Entrada::default();
    for linha in linhas(texto) {
        let linha = linha.trim();
        if let Some(resto) = linha.strip_prefix("#EXTINF:") {
            atual = Entrada::default();
            let (atributos, nome) = separar_nome(resto);
            let pega = |c: &str| atributo(atributos, c).map(str::trim).filter(|v| !v.is_empty());
            atual.id = pega("tvg-id").unwrap_or("").to_string();
            atual.tipo = pega("tvg-type")
                .or_else(|| pega("type"))
                .unwrap_or("")
                .to_ascii_lowercase();
            atual.nome = [Some(nome.trim()), pega("tvg-name")]
                .into_iter()
                .flatten()
                .find(|n| !n.is_empty())
                .unwrap_or("")
                .to_string();
            atual.logo = pega("tvg-logo").filter(|l| eh_http(l)).map(str::to_string);
            atual.grupo = pega("group-title").and_then(primeiro_grupo);
        } else if let Some(g) = linha.strip_prefix("#EXTGRP:") {
            if atual.grupo.is_none() {
                atual.grupo = primeiro_grupo(g);
            }
        } else if let Some(o) = linha.strip_prefix("#EXTVLCOPT:") {
            if let Some((c, v)) = o.split_once('=') {
                cabecalho(&mut atual.fonte, c.trim().trim_start_matches("http-"), v.trim());
            }
        } else if let Some(o) = linha.strip_prefix("#KODIPROP:") {
            if let Some(v) = o.strip_prefix("inputstream.adaptive.license_key=") {
                atual.fonte.chave = opcional(v).filter(|v| v.contains(':'));
            }
        } else if !linha.starts_with('#') {
            let mut entrada = std::mem::take(&mut atual);
            let (url, extras) = linha.split_once('|').unwrap_or((linha, ""));
            for par in extras.split('&') {
                if let Some((c, v)) = par.split_once('=') {
                    cabecalho(&mut entrada.fonte, c.trim(), v.trim());
                }
            }
            if eh_http(url) {
                entrada.fonte.url = url.trim().to_string();
                saida.push(entrada);
            }
        }
    }
    saida
}

/// Canais prontos para a tela: nome limpo, qualidade separada e repetidos juntos.
pub fn canais(entradas: impl IntoIterator<Item = Entrada>) -> Vec<Canal> {
    let mut saida: Vec<Canal> = Vec::new();
    let mut posicao: HashMap<String, usize> = HashMap::new();
    for e in entradas {
        let (mut nome, qualidade) = limpar_nome(&e.nome);
        if nome.is_empty() {
            nome = if e.id.is_empty() {
                format!("Canal {}", saida.len() + 1)
            } else {
                e.id.clone()
            };
        }
        let mut fonte = e.fonte;
        fonte.qualidade = qualidade;
        let chave = normalizar(&nome);
        if let Some(&i) = posicao.get(&chave) {
            let c = &mut saida[i];
            if !c.fontes.iter().any(|f| f.url == fonte.url) {
                c.fontes.push(fonte);
            }
            if c.logo.is_none() {
                c.logo = e.logo;
            }
        } else {
            posicao.insert(chave, saida.len());
            saida.push(Canal {
                nome,
                categoria: e.grupo.unwrap_or_default(),
                logo: e.logo,
                fontes: vec![fonte],
            });
        }
    }
    saida
}

fn primeiro_grupo(g: &str) -> Option<String> {
    g.split(';').next().and_then(opcional)
}

fn cabecalho(f: &mut Fonte, nome: &str, valor: &str) {
    match nome.to_ascii_lowercase().as_str() {
        "referer" | "referrer" => f.referer = opcional(valor),
        "user-agent" => f.agente = opcional(valor),
        _ => {}
    }
}

/// Separa os atributos do nome na primeira vírgula fora de aspas.
fn separar_nome(resto: &str) -> (&str, &str) {
    let mut aspas = false;
    for (i, c) in resto.char_indices() {
        match c {
            '"' => aspas = !aspas,
            ',' if !aspas => return (&resto[..i], &resto[i + 1..]),
            _ => {}
        }
    }
    resto.split_once(',').unwrap_or((resto, ""))
}

fn atributo<'a>(texto: &'a str, chave: &str) -> Option<&'a str> {
    let mut inicio = 0;
    while let Some(p) = texto[inicio..].find(chave) {
        let p = inicio + p;
        let fim = p + chave.len();
        let antes = texto[..p].chars().next_back();
        if antes.is_none_or(|c| c.is_whitespace() || c == '"')
            && let Some(valor) = texto[fim..].strip_prefix("=\"")
        {
            return valor.split('"').next();
        }
        inicio = fim;
    }
    None
}

/// Tira marcas de qualidade e avisos do fim do nome.
fn limpar_nome(nome: &str) -> (String, Option<String>) {
    let mut n = nome.trim();
    let mut qualidade = None;
    loop {
        let abre = match n.chars().next_back() {
            Some(')') => n.rfind('('),
            Some(']') => n.rfind('['),
            _ => None,
        };
        let Some(abre) = abre else { break };
        let dentro = n[abre + 1..n.len() - 1].trim().to_ascii_lowercase();
        let resolucao = dentro
            .strip_suffix(['p', 'i'])
            .is_some_and(|d| d.len() >= 3 && d.bytes().all(|b| b.is_ascii_digit()));
        if resolucao {
            qualidade = Some(dentro);
        } else if !matches!(
            dentro.as_str(),
            "hd" | "sd" | "fhd" | "4k" | "uhd" | "not 24/7" | "geo-blocked"
        ) {
            break;
        }
        n = n[..abre].trim_end();
    }
    (n.to_string(), qualidade)
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::Value;

    #[test]
    fn confere_com_o_gabarito_do_saimo() {
        let lidos = canais(ler_entradas(include_str!("../../tests/dados/edge.m3u")));
        let certo: Vec<Value> = serde_json::from_str(include_str!("../../tests/dados/edge.golden.json")).unwrap();
        assert_eq!(lidos.len(), certo.len());
        for (c, g) in lidos.iter().zip(&certo) {
            assert_eq!(c.nome, g["nome"].as_str().unwrap());
            assert_eq!(c.categoria, g["grupo"].as_str().unwrap_or(""));
            assert_eq!(c.logo.as_deref(), g["logo"].as_str());
            let fontes = g["fontes"].as_array().unwrap();
            assert_eq!(c.fontes.len(), fontes.len(), "{}", c.nome);
            for (f, gf) in c.fontes.iter().zip(fontes) {
                assert_eq!(f.url, gf["url"].as_str().unwrap());
                assert_eq!(f.referer.as_deref(), gf["referer"].as_str());
                assert_eq!(f.agente.as_deref(), gf["ua"].as_str());
                assert_eq!(f.qualidade.as_deref(), gf["qualidade"].as_str());
                let chave = gf["keyId"]
                    .as_str()
                    .map(|k| format!("{k}:{}", gf["key"].as_str().unwrap()));
                assert_eq!(f.chave, chave);
            }
        }
    }
}
