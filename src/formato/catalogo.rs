//! `catalogo.txt`, `restritos.txt` e `radios.txt`.

use super::*;
use std::collections::HashMap;

pub const CATEGORIAS: [&str; 11] = [
    "TV Aberta",
    "Filmes e Séries",
    "Esportes",
    "Notícias",
    "Infantil",
    "Documentários",
    "Pluto TV",
    "24 Horas",
    "Variedades",
    "Músicas",
    "Adulto",
];

pub fn ler(texto: &str) -> Vec<Canal> {
    let mut canais: Vec<Canal> = Vec::new();
    for linha in linhas(texto) {
        if linha.starts_with('#') {
            continue;
        }
        let Some((chave, valor)) = linha.split_once(':') else {
            continue;
        };
        let valor = valor.trim();
        if chave.trim() == "canal" {
            canais.push(Canal {
                nome: valor.to_string(),
                ..Canal::default()
            });
            continue;
        }
        let Some(canal) = canais.last_mut() else {
            continue;
        };
        match chave.trim() {
            "logo" => canal.logo = opcional(valor).filter(|l| eh_http(l)),
            "categoria" => canal.categoria = valor.to_string(),
            "fonte" if eh_http(valor) => canal.fontes.push(Fonte::nova(valor)),
            outro => {
                if let Some(f) = canal.fontes.last_mut() {
                    match outro {
                        "nome" => f.nome = opcional(valor),
                        "qualidade" => f.qualidade = opcional(valor),
                        "referer" => f.referer = opcional(valor),
                        "agente" => f.agente = opcional(valor),
                        "chave" => f.chave = opcional(valor),
                        _ => {}
                    }
                }
            }
        }
    }
    let mut saida = Vec::with_capacity(canais.len());
    juntar(&mut saida, canais);
    saida
}

/// Junta canais novos aos que já existem; o mesmo nome vira fonte de reserva.
pub fn juntar(destino: &mut Vec<Canal>, novos: Vec<Canal>) {
    let mut posicao: HashMap<String, usize> = destino
        .iter()
        .enumerate()
        .map(|(i, c)| (chave_canal(&c.nome), i))
        .collect();
    for mut canal in novos {
        if canal.nome.is_empty() || canal.fontes.is_empty() {
            continue;
        }
        if canal.categoria.is_empty() {
            canal.categoria = deduzir_categoria(&canal.nome).to_string();
        }
        match posicao.get(&chave_canal(&canal.nome)) {
            Some(&i) => {
                let atual = &mut destino[i];
                for f in canal.fontes {
                    if !atual.fontes.iter().any(|a| a.url == f.url) {
                        atual.fontes.push(f);
                    }
                }
                if atual.logo.is_none() {
                    atual.logo = canal.logo;
                }
            }
            None => {
                posicao.insert(chave_canal(&canal.nome), destino.len());
                destino.push(canal);
            }
        }
    }
}

fn deduzir_categoria(nome: &str) -> &'static str {
    const REGRAS: [(&str, &[&str]); 9] = [
        ("Pluto TV", &["pluto"]),
        ("24 Horas", &["24h", "24 horas"]),
        (
            "Esportes",
            &[
                "sport",
                "espn",
                "premiere",
                "combate",
                "futebol",
                "esporte",
                "tnt sports",
                "band sports",
            ],
        ),
        ("Notícias", &["news", "cnn", "jovem pan", "noticia", "bloomberg", "bbc"]),
        (
            "Infantil",
            &[
                "cartoon",
                "kids",
                "gloob",
                "nick",
                "disney",
                "discovery kids",
                "baby",
                "infantil",
            ],
        ),
        (
            "Documentários",
            &[
                "discovery",
                "history",
                "animal planet",
                "nat geo",
                "national geographic",
                "curta",
            ],
        ),
        (
            "Filmes e Séries",
            &[
                "hbo",
                "telecine",
                "megapix",
                "warner",
                "sony",
                "axn",
                "tnt",
                "space",
                "cinemax",
                "universal",
                "paramount",
                "amc",
                "star",
                "fx",
                "a e",
            ],
        ),
        ("Músicas", &["mtv", "multishow", "bis", "music"]),
        (
            "TV Aberta",
            &[
                "globo",
                "sbt",
                "record",
                "band",
                "redetv",
                "rede tv",
                "cultura",
                "tv brasil",
                "gazeta",
            ],
        ),
    ];
    let n = format!(" {} ", normalizar(nome));
    REGRAS
        .iter()
        .find(|(_, palavras)| {
            palavras.iter().any(|p| {
                if p.len() <= 4 {
                    n.contains(&format!(" {p} "))
                } else {
                    n.contains(p)
                }
            })
        })
        .map_or("Variedades", |(c, _)| c)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Radio {
    pub nome: String,
    pub url: String,
    pub logo: Option<String>,
    pub estilo: String,
    pub uf: String,
}

pub fn ler_radios(texto: &str) -> Vec<Radio> {
    let mut vistos = std::collections::HashSet::new();
    linhas(texto)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut p = l.split('|').map(str::trim);
            let nome = p.next().filter(|n| !n.is_empty())?;
            let url = p.next().filter(|u| eh_http(u))?;
            let logo = p.next().and_then(opcional).filter(|l| eh_http(l));
            vistos.insert(normalizar(nome)).then(|| Radio {
                nome: nome.to_string(),
                url: url.to_string(),
                logo,
                estilo: p.next().unwrap_or("").to_string(),
                uf: p.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn atributos_pertencem_a_fonte_acima() {
        let c = ler(
            "\u{feff}# x\ncanal: Teste HD\r\nlogo: https://x/l.png\nreferer: perdido\nfonte: https://x/a.m3u8\nnome: Principal\nreferer: https://r/\nfonte: https://x/b.m3u8\nagente: VLC\n\ncanal: TESTE\nfonte: https://x/c.m3u8\ncanal: Vazio\n",
        );
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].fontes.len(), 3);
        assert_eq!(c[0].fontes[0].referer.as_deref(), Some("https://r/"));
        assert_eq!(c[0].fontes[1].agente.as_deref(), Some("VLC"));
        assert_eq!(c[0].categoria, "Variedades");
    }

    #[test]
    fn radios_com_e_sem_colunas_novas() {
        let r = ler_radios("A|https://x/a.mp3|https://x/l.png|Rock|SP\nB|https://x/b.aac\na|https://x/z\nC|rtmp://x");
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].estilo.as_str(), r[0].uf.as_str()), ("Rock", "SP"));
    }
}
