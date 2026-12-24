//! Guia de programação: `guia.txt` liga o canal a uma chave do `epg.json`.

use super::*;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Programa(pub i64, pub i64, pub String, #[serde(default)] pub String);

#[derive(Default, Deserialize)]
struct Epg {
    #[serde(default)]
    g: HashMap<String, Vec<Programa>>,
    #[serde(default)]
    m: HashMap<String, Vec<Programa>>,
}

/// Programação por nome normalizado do canal.
#[derive(Default)]
pub struct Guia(HashMap<String, Vec<Programa>>);

impl Guia {
    pub fn montar(guia: &str, epg: &str) -> Self {
        let mut epg: Epg = serde_json::from_str(epg).unwrap_or_default();
        let mut saida = HashMap::new();
        for l in linhas(guia) {
            let p: Vec<&str> = l.split('\t').collect();
            let [tipo, canal, chave, ..] = p[..] else {
                continue;
            };
            let tabela = match tipo {
                "guiadetv" => &mut epg.g,
                "meuguia" => &mut epg.m,
                _ => continue,
            };
            // Dois canais podem apontar para a mesma chave, então a grade é copiada.
            if let Some(grade) = tabela.get(chave.trim()) {
                saida.entry(chave_canal(canal)).or_insert_with(|| grade.clone());
            }
        }
        Self(saida)
    }

    pub fn vazio(&self) -> bool {
        self.0.is_empty()
    }

    pub fn grade(&self, canal: &str) -> &[Programa] {
        self.0.get(&chave_canal(canal)).map_or(&[], Vec::as_slice)
    }

    /// Programa de agora e o seguinte.
    pub fn agora(&self, canal: &str, momento: i64) -> (Option<&Programa>, Option<&Programa>) {
        let g = self.grade(canal);
        let seguinte = g.partition_point(|p| p.0 <= momento);
        let atual = seguinte.checked_sub(1).and_then(|i| g.get(i)).filter(|p| p.1 > momento);
        (atual, g.get(seguinte))
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn agora_e_a_seguir() {
        let g = Guia::montar(
            "meuguia\tGlobo HD\tGLB\nguiadetv\tmeu canal\tmc\n",
            r#"{"v":1,"g":{"mc":[[0,5,"Só título"]]},"m":{"GLB":[[10,20,"Jornal","Notícia"],[20,30,"Filme","x"]]}}"#,
        );
        let (a, s) = g.agora("GLOBO", 15);
        assert_eq!(a.unwrap().2, "Jornal");
        assert_eq!(s.unwrap().2, "Filme");
        assert!(g.agora("Globo", 35).0.is_none());
        assert_eq!(g.grade("Meu Canal").len(), 1);
    }
}
