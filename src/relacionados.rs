//! O que da lista do usuário tem a ver com um título: mesma coleção, mesma pessoa, parecidos.

use crate::biblioteca::Titulo;
use crate::formato::acervo::{Detalhes, Fichas};
use crate::formato::normalizar;
use crate::notas::{Obra, separar_ano, separar_numero};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// Posição na lista de cada obra que ela tem, na ordem das obras.
///
/// Vale o número do TMDB. O título que veio sem ele é reconhecido pelo nome, desde que o ano também
/// combine.
pub fn casar(titulos: &[Titulo], fichas: &Fichas, obras: &[Obra]) -> Vec<u32> {
    let mut por_codigo: HashMap<(bool, u32), usize> = HashMap::new();
    let mut por_nome: HashMap<(bool, String), Vec<usize>> = HashMap::new();
    for (i, o) in obras.iter().enumerate() {
        por_codigo.entry((o.serie, o.codigo)).or_insert(i);
        for n in &o.nomes {
            por_nome.entry((o.serie, normalizar(n))).or_default().push(i);
        }
    }
    // De versões iguais, fica a de nome mais curto.
    let mut achados: Vec<Option<(usize, u32)>> = vec![None; obras.len()];
    for (i, t) in titulos.iter().enumerate() {
        let serie = t.tipo.eh_serie();
        let obra = match fichas.codigo(t.tipo, &t.nome) {
            Some(c) => por_codigo.get(&(serie, c)).copied(),
            None => {
                let (nome, no_nome) = separar_ano(&t.nome);
                let (nome, numero) = separar_numero(nome);
                let ano: Option<i32> = no_nome.parse().or(t.ano.parse()).ok();
                por_nome.get(&(serie, normalizar(nome))).and_then(|v| {
                    v.iter().copied().find(|&o| {
                        numero == Some(obras[o].codigo)
                            || ano.zip(obras[o].ano).is_some_and(|(a, b)| (a - b).abs() <= 2)
                    })
                })
            }
        };
        if let Some(o) = obra {
            let este = (t.nome.len(), i as u32);
            if achados[o].is_none_or(|a| este < a) {
                achados[o] = Some(este);
            }
        }
    }
    achados.into_iter().flatten().map(|a| a.1).collect()
}

/// O título de que se procuram parecidos.
pub struct Alvo<'a> {
    pub titulo: &'a Titulo,
    /// Separados por vírgula.
    pub generos: &'a str,
    pub nota: u8,
}

/// Até `quantos` títulos do mesmo tipo e com os mesmos gêneros, dos mais para os menos próximos.
pub fn por_genero(
    titulos: &[Titulo],
    fichas: &Fichas,
    detalhes: &Detalhes,
    alvo: &Alvo,
    fora: &[u32],
    quantos: usize,
) -> Vec<u32> {
    let querido: Vec<&str> = alvo
        .generos
        .split(',')
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .collect();
    if querido.is_empty() {
        return Vec::new();
    }
    let marcas = |t: &Titulo, d: u8| t.marcas | d;
    let a = alvo.titulo;
    let dele = marcas(a, detalhes.de(a.tipo, &a.nome).marcas);
    let mut v: Vec<(Reverse<i32>, u32)> = Vec::new();
    for (i, t) in titulos.iter().enumerate() {
        if t.tipo.eh_serie() != a.tipo.eh_serie() || t.nome == a.nome || fora.contains(&(i as u32)) {
            continue;
        }
        let Some(g) = fichas.generos(t.tipo, &t.nome) else {
            continue;
        };
        let (mut iguais, mut outros) = (0, 0);
        for g in g.split(',') {
            if querido.contains(&g.trim()) {
                iguais += 1
            } else {
                outros += 1
            }
        }
        if iguais == 0 {
            continue;
        }
        let d = detalhes.de(t.tipo, &t.nome);
        // Anime com anime, novela com novela.
        if marcas(t, d.marcas) != dele {
            continue;
        }
        let distancia = if alvo.nota > 0 && d.nota > 0 {
            i32::from(alvo.nota.abs_diff(d.nota))
        } else {
            20
        };
        let pontos = iguais * 100 - outros * 30 - distancia + i32::from(d.popular.min(200)) / 4;
        v.push((Reverse(pontos), i as u32));
    }
    v.sort_unstable();
    // Outras versões do mesmo título não ocupam mais de um lugar.
    let mut vistos: HashSet<u32> = fichas.codigo(a.tipo, &a.nome).into_iter().collect();
    v.into_iter()
        .map(|x| x.1)
        .filter(|&i| {
            let t = &titulos[i as usize];
            fichas.codigo(t.tipo, &t.nome).is_none_or(|c| vistos.insert(c))
        })
        .take(quantos)
        .collect()
}

/// Até `quantos` títulos com palavras do nome em comum, contando mais as raras. É o que resta para
/// as novelinhas sem ficha, e só entre elas: "Magnata" em um filme conhecido não diz nada.
pub fn por_nome(titulos: &[Titulo], fichas: &Fichas, alvo: &Titulo, quantos: usize) -> Vec<u32> {
    let palavras = |t: &str| -> Vec<String> {
        let mut v: Vec<String> = normalizar(t)
            .split(' ')
            .filter(|p| p.len() >= 5 && p.bytes().any(|b| b.is_ascii_alphabetic()))
            .map(String::from)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    let dele = palavras(&alvo.nome);
    let letras = |t: &Titulo| normalizar(&t.nome).replace(' ', "");
    // A mesma novelinha vem de mais de uma lista, com outra pontuação.
    let mut vistos = HashSet::from([letras(alvo)]);
    let mut vezes = vec![0u32; dele.len()];
    let mut v: Vec<(u32, Vec<usize>)> = Vec::new();
    for (i, t) in titulos.iter().enumerate() {
        if t.nome == alvo.nome || fichas.codigo(t.tipo, &t.nome).is_some() {
            continue;
        }
        let iguais: Vec<usize> = palavras(&t.nome)
            .iter()
            .filter_map(|p| dele.binary_search(p).ok())
            .collect();
        if !iguais.is_empty() && vistos.insert(letras(t)) {
            iguais.iter().for_each(|&p| vezes[p] += 1);
            v.push((i as u32, iguais));
        }
    }
    v.sort_by_cached_key(|(i, iguais)| {
        let peso: f32 = iguais.iter().map(|&p| 1.0 / vezes[p] as f32).sum();
        (Reverse((peso * 1e6) as u32), *i)
    });
    v.truncate(quantos);
    v.into_iter().map(|x| x.0).collect()
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::formato::acervo::TipoTitulo;

    fn obra(codigo: u32, nome: &str, ano: i32) -> Obra {
        Obra {
            codigo,
            nomes: [nome.into(), String::new()],
            ano: Some(ano),
            serie: false,
        }
    }

    #[test]
    fn casa_pelo_numero_ou_pelo_nome_com_ano() {
        let filme = |n: &str| Titulo::de_teste(n, TipoTitulo::Filme);
        let t = [
            filme("Superman (1978)"),
            filme("Superman II Dublado"),
            filme("Superman II"),
            filme("Superman IV (1987) (1987)"),
            filme("Supergirl"),
            filme("Outro [77]"),
        ];
        let f = Fichas::ler("f\tSuperman II\t8536\tx\tAção\nf\tSuperman II Dublado\t8536\tx\tAção\n".into());
        let obras = [
            obra(77, "Outro", 1999),
            obra(9411, "Superman IV", 1988),
            obra(8536, "Superman 2", 1980),
            obra(1924, "Superman", 1978),
            obra(9651, "Supergirl", 1984), // sem ano na lista: não dá para ter certeza
        ];
        assert_eq!(casar(&t, &f, &obras), [5, 3, 2, 0]);
    }

    #[test]
    fn novelinhas_parecidas_pelo_nome() {
        let filme = |n: &str| Titulo::de_teste(n, TipoTitulo::Filme);
        let t = [
            filme("Casei com um Magnata"),
            filme("Casei por Engano"),
            filme("CASEI DE NOVO"),
            filme("O Magnata Secreto"),
            filme("Outra Coisa"),
            filme("Magnata Famoso"),
            filme("O MAGNATA: SECRETO"),
        ];
        let f = Fichas::ler("f\tMagnata Famoso\t9\tx\tDrama\n".into());
        assert_eq!(por_nome(&t, &f, &t[0], 9), [3, 1, 2]);
        assert!(por_nome(&t, &f, &t[4], 9).is_empty());
    }

    #[test]
    fn parecidos_do_mesmo_genero() {
        let filme = |n: &str| Titulo::de_teste(n, TipoTitulo::Filme);
        let t = [
            filme("A"),
            filme("Meio"),
            filme("Igual"),
            filme("Igual 4K"),
            filme("Nada"),
            Titulo::de_teste("Série", TipoTitulo::Serie),
        ];
        let f = Fichas::ler(
            "f\tA\t1\tx\tCrime,Drama\nf\tMeio\t2\tx\tCrime,Terror\nf\tIgual\t3\tx\tCrime,Drama\n\
             f\tIgual 4K\t3\tx\tCrime,Drama\nf\tNada\t4\tx\tTerror\ns\tSérie\t5\tx\tCrime,Drama\n"
                .into(),
        );
        let alvo = Alvo {
            titulo: &t[0],
            generos: "Crime, Drama",
            nota: 0,
        };
        let d = Detalhes::default();
        assert_eq!(por_genero(&t, &f, &d, &alvo, &[], 9), [2, 1]);
        assert_eq!(por_genero(&t, &f, &d, &alvo, &[2], 9), [3, 1]);
        assert_eq!(por_genero(&t, &f, &d, &alvo, &[], 1), [2]);
    }
}
