//! Onde ficam a abertura, o resumo e os créditos de um episódio, segundo bases abertas mantidas
//! por quem assiste: TheIntroDB e, na falta dela, IntroDB. Nenhuma pede chave.

use crate::{dados, rede};
use serde::Deserialize;
use std::time::Duration;

const VALIDADE: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parte {
    Resumo,
    Abertura,
    Creditos,
}

/// Em segundos do episódio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trecho {
    pub parte: Parte,
    pub inicio: f64,
    /// `None`: vai até o fim.
    pub fim: Option<f64>,
}

impl Trecho {
    pub fn contem(&self, t: f64) -> bool {
        t >= self.inicio && self.fim.is_none_or(|f| t < f)
    }
}

/// Demora: fora da thread da janela. Vazio quando ninguém marcou este episódio.
pub fn buscar(tmdb: Option<u32>, imdb: Option<&str>, (temporada, episodio): (u16, u16)) -> Vec<Trecho> {
    let pegar = |url: String| {
        dados::ler_copia_nova(&url, VALIDADE).or_else(|| {
            let t = rede::texto(&url).ok()?;
            dados::guardar_copia(&url, &t);
            Some(t)
        })
    };
    let primeira = tmdb.and_then(|c| {
        pegar(format!(
            "https://api.theintrodb.org/v3/media?tmdb_id={c}&season={temporada}&episode={episodio}"
        ))
    });
    let v = primeira.map(|t| ler_tidb(&t)).unwrap_or_default();
    if !v.is_empty() {
        return v;
    }
    imdb.and_then(|i| {
        pegar(format!(
            "https://api.introdb.app/segments?imdb_id={i}&season={temporada}&episode={episodio}"
        ))
    })
    .map(|t| ler_introdb(&t))
    .unwrap_or_default()
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
struct Marca {
    start_ms: Option<u64>,
    end_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tidb {
    intro: Vec<Marca>,
    recap: Vec<Marca>,
    credits: Vec<Marca>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Introdb {
    intro: Option<Marca>,
    recap: Option<Marca>,
    outro: Option<Marca>,
}

fn ler_tidb(t: &str) -> Vec<Trecho> {
    let r: Tidb = serde_json::from_str(t).unwrap_or_default();
    juntar([
        (Parte::Resumo, r.recap),
        (Parte::Abertura, r.intro),
        (Parte::Creditos, r.credits),
    ])
}

fn ler_introdb(t: &str) -> Vec<Trecho> {
    let r: Introdb = serde_json::from_str(t).unwrap_or_default();
    let v = |m: Option<Marca>| m.into_iter().collect();
    juntar([
        (Parte::Resumo, v(r.recap)),
        (Parte::Abertura, v(r.intro)),
        (Parte::Creditos, v(r.outro)),
    ])
}

fn juntar(partes: [(Parte, Vec<Marca>); 3]) -> Vec<Trecho> {
    let segundos = |ms: u64| ms as f64 / 1000.0;
    partes
        .into_iter()
        .flat_map(|(parte, v)| v.into_iter().map(move |m| (parte, m)))
        .map(|(parte, m)| Trecho {
            parte,
            inicio: segundos(m.start_ms.unwrap_or(0)),
            fim: m.end_ms.map(segundos),
        })
        // Sem fim, só os créditos fazem sentido; um trecho de poucos segundos não vale um botão.
        .filter(|t| match t.fim {
            Some(f) => f - t.inicio >= 5.0,
            None => t.parte == Parte::Creditos,
        })
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_as_duas_bases() {
        let v = ler_tidb(
            r#"{"type":"tv","intro":[{"start_ms":null,"end_ms":16627},{"start_ms":100,"end_ms":900}],
                "credits":[{"start_ms":2848809,"end_ms":null}],"recap":[{"start_ms":5,"end_ms":null}]}"#,
        );
        assert_eq!(v.len(), 2);
        assert_eq!(
            (v[0].parte, v[0].inicio, v[0].fim),
            (Parte::Abertura, 0.0, Some(16.627))
        );
        assert!(v[0].contem(3.0) && !v[0].contem(17.0));
        assert!(v[1].contem(9999.0));
        let v =
            ler_introdb(r#"{"intro":{"start_ms":314500,"end_ms":331000,"confidence":1},"recap":null,"outro":null}"#);
        assert_eq!((v.len(), v[0].inicio), (1, 314.5));
        assert!(ler_tidb("erro").is_empty());
    }
}
