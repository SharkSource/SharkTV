//! Diz se uma entrada de M3U é canal, filme ou episódio.

use super::m3u::Entrada;
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tipo {
    Canal,
    Filme,
    Episodio { temporada: u16, episodio: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classificado {
    pub tipo: Tipo,
    pub titulo: String,
    pub ano: Option<u16>,
    pub legendado: bool,
}

const VIDEO: [&str; 9] = ["mp4", "mkv", "avi", "mov", "m4v", "wmv", "mpg", "mpeg", "webm"];

pub fn classificar(e: &Entrada) -> Classificado {
    let url = e.fonte.url.split(['?', '#']).next().unwrap_or("");
    let caminho = url
        .split_once("://")
        .and_then(|(_, r)| r.split_once('/'))
        .map_or("", |(_, c)| c)
        .to_ascii_lowercase();
    let arquivo = caminho.rsplit('/').next().unwrap_or("");
    let extensao = arquivo.rsplit_once('.').map_or("", |(_, x)| x);
    let grupo = normalizar(e.grupo.as_deref().unwrap_or(""));
    let (base, legendado) = tirar_legendado(&e.nome);
    let marca = marca_de_episodio(&base);
    let com_barra = format!("/{caminho}");

    let eh_video = VIDEO.contains(&extensao);
    let grupo_vod = [
        "filme",
        "serie",
        "novela",
        "anime",
        "dorama",
        "vod",
        "movie",
        "lancamento",
    ]
    .iter()
    .any(|p| grupo.contains(p))
        && !grupo.split(' ').any(|p| p == "24h" || p == "24");

    let filme = |titulo: &str| Classificado {
        tipo: Tipo::Filme,
        ano: ano_no_fim(titulo).map(|(_, a)| a),
        titulo: titulo.to_string(),
        legendado,
    };
    let vod = || match &marca {
        Some((antes, temporada, episodio)) => {
            let antes = antes.as_str();
            let (titulo, ano) = ano_no_fim(antes).map_or((antes, None), |(t, a)| (t, Some(a)));
            Classificado {
                tipo: Tipo::Episodio {
                    temporada: *temporada,
                    episodio: *episodio,
                },
                titulo: titulo.to_string(),
                ano,
                legendado,
            }
        }
        None => filme(&sem_ano_repetido(sem_extensao(&base))),
    };
    let canal = || Classificado {
        tipo: Tipo::Canal,
        titulo: e.nome.clone(),
        ano: None,
        legendado: false,
    };

    if e.tipo.contains("movie") || com_barra.contains("/movie/") {
        return filme(&sem_ano_repetido(sem_extensao(&base)));
    }
    if e.tipo.contains("series") || com_barra.contains("/series/") {
        return vod();
    }
    if com_barra.contains("/live/") || extensao == "ts" || fluxo_xtream(&caminho) {
        return canal();
    }
    if eh_video {
        return vod();
    }
    if grupo_vod && (marca.is_some() || ano_no_fim(&base).is_some()) {
        return vod();
    }
    canal()
}

/// `usuario/senha/123` ou `usuario/senha/123.m3u8`: canal ao vivo do Xtream.
fn fluxo_xtream(caminho: &str) -> bool {
    let p: Vec<&str> = caminho.split('/').collect();
    p.len() == 3 && {
        let id = p[2].trim_end_matches(".m3u8");
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
    }
}

fn tirar_legendado(nome: &str) -> (String, bool) {
    let mut n = nome.trim().to_string();
    for m in [
        "[L]",
        "[l]",
        "[LEG]",
        "[Leg]",
        "(LEG)",
        "(Leg)",
        "[Legendado]",
        "[LEGENDADO]",
        "(Legendado)",
    ] {
        if let Some(p) = n.find(m) {
            n.replace_range(p..p + m.len(), "");
            let limpo = n.split_whitespace().collect::<Vec<_>>().join(" ");
            return (limpo, true);
        }
    }
    (n, false)
}

fn sem_extensao(nome: &str) -> &str {
    match nome.rsplit_once('.') {
        Some((antes, x)) if VIDEO.contains(&x.to_ascii_lowercase().as_str()) => antes,
        _ => nome,
    }
}

pub fn ano_no_fim(nome: &str) -> Option<(&str, u16)> {
    let n = nome.trim_end().strip_suffix(')')?;
    let (antes, dentro) = n.rsplit_once('(')?;
    let ano: u16 = (dentro.len() == 4).then(|| dentro.parse().ok()).flatten()?;
    (1880..2100).contains(&ano).then(|| (antes.trim_end(), ano))
}

fn sem_ano_repetido(nome: &str) -> String {
    let mut n = nome.trim();
    while let Some((antes, a)) = ano_no_fim(n) {
        match ano_no_fim(antes) {
            Some((_, b)) if a == b => n = antes,
            _ => break,
        }
    }
    n.to_string()
}

/// Acha `S01E02`, `T1E2`, `1x02`, `Temporada 1 Episódio 2`, `Ep. 3` e `Capítulo 4`.
/// Devolve o que vem antes, a temporada e o episódio.
fn marca_de_episodio(nome: &str) -> Option<(String, u16, u16)> {
    let original: Vec<char> = nome.chars().collect();
    let t: Vec<char> = original.iter().copied().map(dobrar).collect();
    let numero = |i: usize| -> Option<(u16, usize)> {
        let fim = (i..t.len()).find(|&j| !t[j].is_ascii_digit()).unwrap_or(t.len());
        (fim > i && fim - i <= 4)
            .then(|| t[i..fim].iter().collect::<String>().parse().ok())
            .flatten()
            .map(|n| (n, fim))
    };
    let pula = |mut i: usize| {
        while t.get(i).is_some_and(|c| matches!(c, ' ' | '.' | '-' | '_' | ':')) {
            i += 1;
        }
        i
    };
    let palavra = |i: usize, p: &str| {
        let fim = i + p.len();
        (fim <= t.len() && t[i..fim].iter().copied().eq(p.chars())).then_some(fim)
    };
    let episodio = |i: usize| {
        ["episodio", "capitulo", "ep", "cap", "e"]
            .iter()
            .find_map(|p| palavra(i, p).and_then(|f| numero(pula(f))))
    };
    for i in 1..t.len() {
        if t[i - 1].is_alphanumeric() {
            continue;
        }
        let achado = ["temporada", "season", "s", "t"]
            .iter()
            .find_map(|p| palavra(i, p).and_then(|f| numero(pula(f))))
            .and_then(|(temp, f)| episodio(pula(f)).map(|(ep, _)| (temp, ep)))
            .or_else(|| {
                let (temp, f) = numero(i)?;
                let (ep, fim) = numero(palavra(f, "x")?)?;
                (f - i <= 2 && fim - f <= 4 && t.get(fim).is_none_or(|c| !c.is_alphanumeric())).then_some((temp, ep))
            })
            .or_else(|| {
                ["episodio", "capitulo", "ep", "cap"]
                    .iter()
                    .find_map(|p| palavra(i, p).and_then(|f| numero(pula(f))))
                    .map(|(ep, _)| (1, ep))
            });
        if let Some((temp, ep)) = achado {
            let antes: String = original[..i].iter().collect();
            let antes = antes.trim_end_matches([' ', '-', '|', ':', '.', '_']).trim();
            if !antes.is_empty() {
                return Some((antes.to_string(), temp, ep));
            }
        }
    }
    None
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::Value;

    #[test]
    fn confere_com_o_gabarito_do_saimo() {
        let entradas = m3u::ler_entradas(include_str!("../../tests/dados/classificar.m3u"));
        let certo: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/dados/classificar.esperado.json")).unwrap();
        assert_eq!(entradas.len(), certo.len());
        for (e, g) in entradas.iter().zip(&certo) {
            let c = classificar(e);
            let nome = &e.nome;
            let tipo = match c.tipo {
                Tipo::Canal => "canal",
                Tipo::Filme => "filme",
                Tipo::Episodio { .. } => "episodio",
            };
            assert_eq!(tipo, g["tipo"], "{nome}");
            if c.tipo == Tipo::Canal {
                continue;
            }
            assert_eq!(c.titulo, g["titulo"], "{nome}");
            assert_eq!(c.ano.map_or(String::new(), |a| a.to_string()), g["ano"], "{nome}");
            assert_eq!(if c.legendado { "leg" } else { "dub" }, g["versao"], "{nome}");
            if let Tipo::Episodio { temporada, episodio } = c.tipo {
                assert_eq!(
                    (temporada, episodio),
                    (
                        g["temporada"].as_u64().unwrap() as u16,
                        g["episodio"].as_u64().unwrap() as u16
                    ),
                    "{nome}"
                );
            }
        }
    }
}
