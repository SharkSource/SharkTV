//! Séries gravadas sozinhas: quais programas do guia são episódios que ainda não foram gravados.

use crate::dados::{Dados, Marcado, Seguida, resumo};
use crate::formato::guia::{Guia, Programa};
use crate::formato::normalizar;
use std::collections::HashSet;

const DIA: i64 = 86400;
/// Antes desta hora, a madrugada ainda é do dia anterior.
const VIRADA: i64 = 5 * 3600;
/// Diferença entre dois dias que ainda conta como o mesmo horário.
const PERTO: i64 = 40 * 60;
/// Um resumo menor é só o gênero.
const RESUMO: usize = 25;
/// Quem abre o app até este tempo depois do começo ainda grava o episódio.
const ATRASO: i64 = 600;

fn do_texto(p: &Programa) -> Option<u64> {
    let t = normalizar(&p.3);
    (t.chars().count() >= RESUMO).then(|| resumo(&t))
}

fn do_dia(p: &Programa, fuso: i64) -> u64 {
    resumo(&format!("dia {}", (p.0 + fuso - VIRADA).div_euclid(DIA)))
}

/// Por onde o episódio é reconhecido depois: pelo resumo e pelo dia.
pub fn chaves(p: &Programa, fuso: i64) -> Vec<u64> {
    do_texto(p).into_iter().chain([do_dia(p, fuso)]).collect()
}

/// Os episódios por vir. Quando o guia dá um resumo para cada um, a reprise é a que repete o resumo;
/// quando o texto é sempre o mesmo, vale uma exibição por dia.
fn faltam<'a>(grade: &'a [Programa], s: &Seguida, agora: i64, fuso: i64) -> Vec<&'a Programa> {
    let nome = normalizar(&s.nome);
    let mut v: Vec<&Programa> = grade.iter().filter(|p| normalizar(&p.2) == nome).collect();
    v.sort_by_key(|p| p.0);
    let textos: Vec<Option<u64>> = v.iter().map(|p| do_texto(p)).collect();
    let muda = textos.iter().flatten().collect::<HashSet<_>>().len() > 1;
    // O mesmo texto no mesmo horário de outro dia fala da série, não do episódio.
    let geral = |i: usize| {
        v.iter().zip(&textos).any(|(q, t)| {
            let d = (q.0 - v[i].0).abs();
            *t == textos[i] && d > DIA / 2 && (d + PERTO).rem_euclid(DIA) <= 2 * PERTO
        })
    };
    let mut feitos: HashSet<u64> = s.feitos.iter().copied().collect();
    (0..v.len())
        .filter(|&i| v[i].0 > agora - ATRASO && v[i].1 > agora)
        .filter(|&i| {
            let chave = textos[i].filter(|_| muda && !geral(i));
            feitos.insert(chave.unwrap_or_else(|| do_dia(v[i], fuso)))
        })
        .map(|i| v[i])
        .collect()
}

/// A lista de marcados refeita com o guia de agora. O que o usuário marcou à mão fica.
pub fn marcados(d: &Dados, guia: &Guia, agora: i64, fuso: i64) -> Vec<Marcado> {
    let fica = |m: &&Marcado| m.serie.is_empty() || m.inicio <= agora || guia.grade(&m.canal).is_empty();
    let mut v: Vec<Marcado> = d.marcados.iter().filter(fica).cloned().collect();
    for s in &d.seguidas {
        for p in faltam(guia.grade(&s.canal), s, agora, fuso) {
            match v.iter_mut().find(|m| m.canal == s.canal && m.inicio == p.0) {
                Some(m) if m.gravar => {}
                Some(m) => (m.gravar, m.serie) = (true, chaves(p, fuso)),
                None => v.push(Marcado {
                    canal: s.canal.clone(),
                    nome: p.2.clone(),
                    inicio: p.0,
                    fim: p.1,
                    gravar: true,
                    serie: chaves(p, fuso),
                }),
            }
        }
    }
    v.sort_by_key(|m| m.inicio);
    v
}

#[cfg(test)]
mod testes {
    use super::*;

    const H: i64 = 3600;
    const UM: &str = "Takae e Ernesto amparam Suzi, e o delegado avisa Rogério";
    const DOIS: &str = "Rogério segue Taís, e Katina e Nikos se abraçam felizes";
    const GERAL: &str = "Bela perde a melhor amiga e precisa criar os três filhos";

    fn p(hora: i64, resumo: &str) -> Programa {
        Programa(hora * H, hora * H + H, "Belíssima".into(), resumo.into())
    }

    fn horas(grade: &[Programa], feitos: Vec<u64>, agora: i64) -> Vec<i64> {
        let s = Seguida {
            canal: "A".into(),
            nome: "BELISSIMA".into(),
            feitos,
        };
        faltam(grade, &s, agora * H, 0).iter().map(|p| p.0 / H).collect()
    }

    #[test]
    fn reprise_nao_grava_de_novo() {
        // Às 22 h um episódio, às 8 h a reprise dele e às 22 h o seguinte.
        let g = [p(22, UM), p(32, UM), p(46, DOIS), p(56, DOIS)];
        assert_eq!(horas(&g, vec![], 10), [22, 46]);
        assert_eq!(horas(&g, chaves(&g[0], 0), 23), [46]);
        // Perdeu a primeira exibição: vale a reprise.
        assert_eq!(horas(&g, vec![], 24), [32, 46]);
    }

    #[test]
    fn resumo_igual_vale_uma_por_dia() {
        // A reprise das 2 h ainda é do dia anterior.
        let g = [p(21, GERAL), p(26, GERAL), p(45, GERAL), p(50, GERAL)];
        assert_eq!(horas(&g, vec![], 10), [21, 45]);
        assert_eq!(horas(&g, chaves(&g[0], 0), 22), [45]);
        let genero = [p(8, "Animação"), p(9, "Animação"), p(10, "Aventura")];
        assert_eq!(horas(&genero, vec![], 0), [8]);
        // O texto geral de amanhã não é confundido com a reprise de hoje.
        let misto = [p(21, GERAL), p(22, UM), p(45, GERAL)];
        assert_eq!(horas(&misto, vec![], 10), [21, 22, 45]);
    }

    #[test]
    fn guia_novo_refaz_so_o_automatico() {
        let guia = |inicio: i64| {
            let epg = format!(r#"{{"g":{{"a":[[{inicio},{},"Belíssima","{UM}"]]}}}}"#, inicio + H);
            Guia::montar("guiadetv\tA\ta\n", &epg)
        };
        let manual = Marcado {
            canal: "A".into(),
            nome: "Jornal".into(),
            inicio: 5 * H,
            fim: 6 * H,
            gravar: true,
            serie: vec![],
        };
        let mut d = Dados {
            marcados: vec![manual.clone()],
            ..Dados::default()
        };
        d.seguir("A", "Belíssima", true);
        d.marcados = marcados(&d, &guia(9 * H), H, 0);
        assert_eq!(d.marcados.len(), 2);
        // O horário mudou no guia.
        d.marcados = marcados(&d, &guia(10 * H), H, 0);
        assert_eq!(d.marcados.iter().map(|m| m.inicio / H).collect::<Vec<_>>(), [5, 10]);
        // Sem guia, nada se perde.
        assert_eq!(marcados(&d, &Guia::default(), H, 0).len(), 2);
        // Quem desmarca um episódio não o vê voltar.
        d.desmarcar("A", 10 * H);
        d.marcados = marcados(&d, &guia(10 * H), H, 0);
        assert_eq!(d.marcados.len(), 1);
        d.seguir("A", "Belíssima", false);
        assert_eq!(d.marcados, [manual]);
    }
}
