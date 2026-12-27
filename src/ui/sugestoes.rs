//! "Para você": títulos da lista recomendados a partir do que o usuário viu.

use super::cartoes::Capa;
use super::paginas::capa_de;
use super::{Janela, Message};
use nucleo::biblioteca;
use nucleo::dados::Grupo;
use nucleo::formato::acervo::TipoTitulo;
use nucleo::notas::{self, Obra, Procurado};
use nucleo::relacionados::{self, Alvo};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use windows_reactor::*;

const MAXIMO: usize = 40;
const MINIMO: usize = 4;
/// Títulos vistos usados como ponto de partida.
const SEMENTES: usize = 8;

/// Junta as recomendações: vale mais o que aparece cedo e em mais de uma.
fn misturar(listas: Vec<Vec<Obra>>) -> Vec<Obra> {
    let mut pontos: HashMap<(bool, u32), (f64, Obra)> = HashMap::new();
    for lista in listas {
        for (i, o) in lista.into_iter().enumerate() {
            pontos.entry((o.serie, o.codigo)).or_insert_with(|| (0.0, o)).0 += 1.0 / (i as f64 + 5.0);
        }
    }
    let mut v: Vec<(f64, Obra)> = pontos.into_values().collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.codigo.cmp(&b.1.codigo)));
    v.into_iter().map(|x| x.1).collect()
}

impl Janela {
    /// O que o usuário viu por último, do mais recente para o mais antigo.
    fn sementes(&self) -> Vec<(TipoTitulo, String)> {
        let d = &self.dados;
        let continuar = d.continuar.iter().take(5).map(|p| (p.tipo, p.titulo.clone()));
        let mut vistos: Vec<(TipoTitulo, String)> = Vec::new();
        for x in d.vistos.iter().rev() {
            let tipo = if x.serie { TipoTitulo::Serie } else { TipoTitulo::Filme };
            if !vistos.iter().any(|y| y.1 == x.titulo) {
                vistos.push((tipo, x.titulo.clone()));
                if vistos.len() == 4 {
                    break;
                }
            }
        }
        let favoritos = d.favoritos.iter().rev().filter_map(|f| match f.grupo {
            Grupo::Titulo(t) => Some((t, f.nome.clone())),
            _ => None,
        });
        let mut nomes = HashSet::new();
        continuar
            .chain(vistos)
            .chain(favoritos.take(3))
            .filter(|x| nomes.insert((x.0.eh_serie(), x.1.clone())))
            .take(SEMENTES)
            .collect()
    }

    /// Refaz a fileira se o histórico ou a lista mudou desde a última vez.
    pub(super) fn recomendar(&mut self, context: &ComponentContext<Self>) {
        if self.titulos.is_empty() {
            self.para_voce.clear();
            return;
        }
        let sementes = self.sementes();
        let agora = (sementes.clone(), Rc::as_ptr(&self.titulos) as usize);
        if self.semeado.as_ref() == Some(&agora) {
            return;
        }
        self.semeado = Some(agora);
        if sementes.is_empty() {
            self.para_voce.clear();
            return;
        }
        let chave = self.dados.chave_tmdb.clone();
        if chave.is_empty() {
            return self.montar_sugestoes(Vec::new());
        }
        let procurados: Vec<Procurado> = sementes
            .into_iter()
            .map(|(tipo, nome)| Procurado {
                codigo: self.fichas.codigo(tipo, &nome),
                ano: biblioteca::achar(&self.titulos, tipo, &nome)
                    .map(|t| t.ano.to_string())
                    .unwrap_or_default(),
                nome,
                serie: tipo.eh_serie(),
                pelo_stremio: false,
            })
            .collect();
        self.pedidos += 1;
        self.sugerindo = self.pedidos;
        let n = self.pedidos;
        context.spawn_background(move |_| {
            let v = procurados
                .iter()
                .filter_map(|p| notas::recomendados(p, &chave).ok())
                .collect();
            Message::Sugestoes(n, v)
        });
    }

    pub(super) fn montar_sugestoes(&mut self, listas: Vec<Vec<Obra>>) {
        let Some((sementes, _)) = self.semeado.clone() else {
            return;
        };
        let achados = relacionados::casar(&self.titulos, &self.fichas, &misturar(listas));
        let mut fora: HashSet<(bool, u32)> = HashSet::new();
        for (tipo, nome) in &sementes {
            fora.extend(self.fichas.codigo(*tipo, nome).map(|c| (tipo.eh_serie(), c)));
        }
        let mut v: Vec<u32> = achados;
        if v.len() < MAXIMO / 2 {
            // Sem o TMDB, ou com pouco dele, valem os gêneros dos mais recentes, um de cada por vez.
            let grupos: Vec<Vec<u32>> = sementes
                .iter()
                .filter_map(|(tipo, nome)| {
                    let titulo = biblioteca::achar(&self.titulos, *tipo, nome)?;
                    let generos = self.fichas.generos(*tipo, nome)?;
                    let alvo = Alvo {
                        titulo,
                        generos: &generos,
                        nota: self.detalhes.de(*tipo, nome).nota,
                    };
                    let parecidos =
                        relacionados::por_genero(&self.titulos, &self.fichas, &self.detalhes, &alvo, &v, 12);
                    Some(parecidos)
                })
                .take(3)
                .collect();
            for i in 0..12 {
                for g in &grupos {
                    v.extend(
                        g.get(i)
                            .filter(|x| !v.contains(x))
                            .copied()
                            .into_iter()
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
        let d = &self.dados;
        let mut capas: Vec<Capa> = Vec::new();
        for i in v {
            let t = &self.titulos[i as usize];
            let serie = t.tipo.eh_serie();
            let conhecido = d.progresso(t.tipo, &t.nome).is_some()
                || d.vistos.iter().any(|x| x.serie == serie && *x.titulo == *t.nome)
                || d.eh_favorito(Grupo::Titulo(t.tipo), &t.nome)
                || sementes.iter().any(|s| s.0.eh_serie() == serie && *s.1 == *t.nome);
            // Versões da mesma obra não ocupam dois lugares.
            let repetido = self
                .fichas
                .codigo(t.tipo, &t.nome)
                .is_some_and(|c| !fora.insert((serie, c)));
            if !conhecido && !repetido {
                capas.push(capa_de(t));
            }
            if capas.len() == MAXIMO {
                break;
            }
        }
        if capas.len() < MINIMO {
            capas.clear();
        }
        self.para_voce = capas;
        self.versao += 1;
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn recomendado_por_dois_vem_antes() {
        let o = |codigo| Obra {
            codigo,
            nomes: [String::new(), String::new()],
            ano: None,
            serie: false,
        };
        let v = misturar(vec![vec![o(1), o(2), o(3)], vec![o(4), o(3)]]);
        assert_eq!(v[0].codigo, 3);
        assert_eq!(v.len(), 4);
        assert!(misturar(Vec::new()).is_empty());
    }
}
