//! Conta Xtream (`player_api.php`): canais, filmes e séries.

use super::acervo::{Episodio, Versao};
use super::*;
use serde::de::{Deserializer, IgnoredAny};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conta {
    pub servidor: String,
    pub usuario: String,
    pub senha: String,
}

impl Conta {
    /// Reconhece um link `…/get.php?username=…&password=…`.
    pub fn do_link(link: &str) -> Option<Self> {
        let (servidor, consulta) = link.trim().split_once("/get.php?")?;
        let pega = |c: &str| {
            consulta
                .split('&')
                .find_map(|p| p.strip_prefix(c)?.strip_prefix('='))
                .map(decodificar)
        };
        Some(Self {
            servidor: servidor.trim_end_matches('/').to_string(),
            usuario: pega("username")?,
            senha: pega("password")?,
        })
    }

    pub fn link(&self) -> String {
        format!(
            "{}/get.php?username={}&password={}&type=m3u_plus&output=ts",
            self.servidor,
            codificar(&self.usuario),
            codificar(&self.senha)
        )
    }

    pub fn api(&self, acao: &str) -> String {
        format!(
            "{}/player_api.php?username={}&password={}&action={acao}",
            self.servidor,
            codificar(&self.usuario),
            codificar(&self.senha)
        )
    }

    fn arquivo(&self, pasta: &str, id: &str, extensao: &str) -> String {
        format!(
            "{}/{pasta}/{}/{}/{id}.{extensao}",
            self.servidor,
            codificar(&self.usuario),
            codificar(&self.senha)
        )
    }

    pub fn filme(&self, id: &str, extensao: &str) -> Vec<Versao> {
        self.assistir("movie", id, extensao)
    }

    fn assistir(&self, pasta: &str, id: &str, extensao: &str) -> Vec<Versao> {
        let extensao = if extensao.is_empty() { "mp4" } else { extensao };
        vec![Versao {
            nome: "Assistir",
            fontes: vec![Fonte::nova(self.arquivo(pasta, id, extensao))],
        }]
    }

    pub fn canais(&self, categorias: &str, canais: &str) -> serde_json::Result<Vec<Canal>> {
        let nomes = ler_categorias(categorias);
        let lista: Vec<Item> = serde_json::from_str(canais)?;
        Ok(lista
            .into_iter()
            .filter(|i| !i.id.is_empty() && !i.nome.is_empty())
            .map(|i| Canal {
                categoria: nomes.get(&i.categoria).cloned().unwrap_or_default(),
                fontes: ["ts", "m3u8"]
                    .iter()
                    .map(|x| Fonte::nova(self.arquivo("live", &i.id, x)))
                    .collect(),
                logo: Some(i.logo).filter(|l| eh_http(l)),
                nome: i.nome,
            })
            .collect())
    }

    pub fn episodios(&self, info: &str) -> serde_json::Result<Vec<Episodio>> {
        #[derive(Deserialize)]
        struct Info {
            #[serde(default, deserialize_with = "temporadas")]
            episodes: Vec<Ep>,
        }
        let info: Info = serde_json::from_str(info)?;
        let mut saida: Vec<Episodio> = info
            .episodes
            .into_iter()
            .map(|e| Episodio {
                temporada: e.season.parse().unwrap_or(1),
                numero: e.episode_num.parse().unwrap_or(0),
                nome: e.title,
                versoes: self.assistir("series", &e.id, &e.extensao),
            })
            .collect();
        saida.sort_by_key(|e| (e.temporada, e.numero));
        Ok(saida)
    }
}

#[derive(Deserialize)]
struct Ep {
    #[serde(default, deserialize_with = "solto")]
    id: String,
    #[serde(default, deserialize_with = "solto")]
    episode_num: String,
    #[serde(default, deserialize_with = "solto")]
    season: String,
    #[serde(default, deserialize_with = "solto")]
    title: String,
    #[serde(default, rename = "container_extension", deserialize_with = "solto")]
    extensao: String,
}

/// Item de `get_live_streams`, `get_vod_streams` ou `get_series`.
#[derive(Deserialize)]
#[serde(from = "Cru")]
pub struct Item {
    pub id: String,
    pub nome: String,
    pub logo: String,
    pub categoria: String,
    pub extensao: String,
}

/// O número e a capa mudam de nome conforme a lista, e alguns servidores mandam os dois.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Cru {
    #[serde(deserialize_with = "solto")]
    stream_id: String,
    #[serde(deserialize_with = "solto")]
    series_id: String,
    #[serde(deserialize_with = "solto")]
    name: String,
    #[serde(deserialize_with = "solto")]
    stream_icon: String,
    #[serde(deserialize_with = "solto")]
    cover: String,
    #[serde(deserialize_with = "solto")]
    category_id: String,
    #[serde(deserialize_with = "solto")]
    container_extension: String,
}

impl From<Cru> for Item {
    fn from(c: Cru) -> Self {
        let primeiro = |a: String, b: String| if a.is_empty() { b } else { a };
        Self {
            id: primeiro(c.series_id, c.stream_id),
            nome: c.name,
            logo: primeiro(c.stream_icon, c.cover),
            categoria: c.category_id,
            extensao: c.container_extension,
        }
    }
}

pub fn ler_categorias(texto: &str) -> HashMap<String, String> {
    #[derive(Deserialize)]
    struct Categoria {
        #[serde(deserialize_with = "solto")]
        category_id: String,
        #[serde(deserialize_with = "solto")]
        category_name: String,
    }
    serde_json::from_str::<Vec<Categoria>>(texto)
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.category_id, c.category_name))
        .collect()
}

/// Os servidores misturam texto, número e nulo no mesmo campo.
fn solto<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Valor {
        Texto(String),
        Numero(serde_json::Number),
        Outro(IgnoredAny),
    }
    Ok(match Valor::deserialize(d)? {
        Valor::Texto(t) => t.trim().to_string(),
        Valor::Numero(n) => n.to_string(),
        Valor::Outro(_) => String::new(),
    })
}

/// `episodes` vem como objeto por temporada ou como lista de listas.
fn temporadas<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Ep>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Forma {
        Mapa(HashMap<String, Vec<Ep>>),
        Listas(Vec<Vec<Ep>>),
        Outro(IgnoredAny),
    }
    Ok(match Forma::deserialize(d)? {
        Forma::Mapa(m) => m.into_values().flatten().collect(),
        Forma::Listas(l) => l.into_iter().flatten().collect(),
        Forma::Outro(_) => Vec::new(),
    })
}

fn codificar(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for b in t.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~@".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

fn decodificar(t: &str) -> String {
    let b = t.as_bytes();
    let mut s = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hexa = (b[i] == b'%')
            .then(|| t.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hexa {
            Some(v) => {
                s.push(v);
                i += 3;
            }
            None => {
                s.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&s).into_owned()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn conta_canais_e_episodios() {
        let c = Conta::do_link("http://s.com:80/get.php?username=joao%40x&password=a%26b&type=m3u").unwrap();
        assert_eq!((c.usuario.as_str(), c.senha.as_str()), ("joao@x", "a&b"));
        assert_eq!(Conta::do_link(&c.link()), Some(c.clone()));
        let canais = c
            .canais(
                r#"[{"category_id":"7","category_name":"Abertos"}]"#,
                r#"[{"name":"Globo","stream_id":12,"stream_icon":null,"category_id":"7"}]"#,
            )
            .unwrap();
        assert_eq!(canais[0].categoria, "Abertos");
        assert_eq!(canais[0].fontes[0].url, "http://s.com:80/live/joao@x/a%26b/12.ts");
        let e = c
            .episodios(r#"{"episodes":{"2":[{"id":"9","episode_num":"1","season":2,"title":"T","container_extension":"mkv"}],"1":[{"id":8,"episode_num":3,"season":1}]}}"#)
            .unwrap();
        assert_eq!((e[0].temporada, e[0].numero, e[1].temporada), (1, 3, 2));
        assert!(e[1].versoes[0].fontes[0].url.ends_with("/9.mkv"));
        // Um campo nulo não esvazia a série.
        let e = c
            .episodios(r#"{"episodes":{"1":[{"id":8,"container_extension":null}]}}"#)
            .unwrap();
        assert!(e[0].versoes[0].fontes[0].url.ends_with("/8.mp4"));
        // Os dois nomes do mesmo campo não derrubam a lista.
        let i: Vec<Item> = serde_json::from_str(
            r#"[{"series_id":5,"stream_id":null,"name":"S","cover":"http://c","stream_icon":""}]"#,
        )
        .unwrap();
        assert_eq!((i[0].id.as_str(), i[0].logo.as_str()), ("5", "http://c"));
        let barra = Conta::do_link("http://s.com//get.php?username=a&password=b").unwrap();
        assert_eq!(barra.servidor, "http://s.com");
    }
}
