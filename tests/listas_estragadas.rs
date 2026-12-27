//! Listas com letras trocadas ou cortadas no meio não podem derrubar o app.

use nucleo::formato::acervo::{self, Detalhes, Fichas, Indice, TipoTitulo};
use nucleo::formato::classificar::classificar;
use nucleo::formato::guia::Guia;
use nucleo::formato::xtream::{self, Conta};
use nucleo::formato::{catalogo, chave_canal, eh_adulto, letra, m3u, normalizar};

/// Pedaços que os formatos usam, com acentos e números no limite.
const PEDACOS: [&str; 44] = [
    "\n",
    "\n",
    "\t",
    "\t",
    "|",
    "#",
    "# ",
    "=",
    "\"",
    ",",
    ";",
    ":",
    "@",
    "~",
    "*",
    "[",
    "]",
    "(2019)",
    "S01E02",
    "T1 E3",
    "1x02",
    "ção",
    "É",
    "ß",
    "🎬",
    "İ",
    "-1",
    "0",
    "7",
    "65535",
    "65536",
    "4294967296",
    "99999999999999999999",
    "http://h/a.m3u8",
    "https://",
    "{",
    "}",
    "null",
    "#EXTINF:-1 tvg-logo=\"",
    "group-title=\"Séries\",",
    "L",
    "Dublado",
    " ",
    "+3",
];

#[test]
fn nenhuma_lista_derruba() {
    let voltas: usize = std::env::var("VOLTAS").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let mut semente = 5u32;
    let mut sorte = |n: usize| {
        semente = semente.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (semente >> 8) as usize % n
    };
    let conta = Conta {
        servidor: "http://h".into(),
        usuario: "a".into(),
        senha: "b".into(),
    };
    let amostras = [
        include_str!("dados/edge.m3u"),
        include_str!("dados/classificar.m3u"),
        r#"{"episodes":{"1":[{"id":8,"episode_num":3,"season":1,"title":"Ação"}]}}"#,
        "",
    ];
    for volta in 0..1500 * voltas {
        // Metade é uma lista de verdade com enxertos; metade, só pedaços soltos.
        let mut t: Vec<char> = amostras[volta % amostras.len()].chars().collect();
        for _ in 0..1 + sorte(30) {
            let onde = sorte(t.len() + 1);
            let fim = (onde + sorte(4)).min(t.len());
            t.splice(onde..fim, PEDACOS[sorte(PEDACOS.len())].chars());
        }
        let t: String = t.into_iter().collect();
        let nome = t.lines().next().unwrap_or("");

        let entradas = m3u::ler_entradas(&t);
        for e in &entradas {
            classificar(e);
        }
        let mut canais = m3u::canais(entradas);
        catalogo::juntar(&mut canais, catalogo::ler(&t));
        catalogo::ler_radios(&t);
        let indice = Indice::ler(&t);
        indice.fontes(&t);
        _ = indice.resolver(nome);
        acervo::filme(&t, nome, &indice);
        _ = acervo::pedaco(&t, nome, "2019");
        acervo::episodios(&t, nome, "", &indice);
        acervo::cabecalhos(&t).count();
        acervo::busca(&t).count();
        acervo::destaques(&t);
        for n in acervo::novelinhas(&t) {
            Fichas::linha_de_novelinha(&n);
        }
        Detalhes::ler(&t, &t).de(TipoTitulo::Serie, nome);
        let f = Fichas::ler(t.clone());
        _ = (f.capa(TipoTitulo::Filme, nome), f.generos(TipoTitulo::Filme, nome));
        _ = (f.codigo(TipoTitulo::Filme, nome), f.sinopse(TipoTitulo::Filme, nome));
        Guia::montar(&t, &t).agora(nome, 0);
        _ = (conta.canais(&t, &t), conta.episodios(&t), Conta::do_link(&t));
        xtream::ler_categorias(&t);
        _ = (normalizar(&t), chave_canal(&t), letra(&t), eh_adulto(nome, &t));
    }
}
