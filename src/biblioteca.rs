//! Junta todas as listas do usuário em um só acervo, carregado em segundo plano.

use crate::addons::Addon;
use crate::dados::{self, Lista};
use crate::formato::acervo::{self, Destaque, Detalhes, Episodio, Fichas, Indice, TipoTitulo, Versao, marca};
use crate::formato::catalogo::{self, Radio};
use crate::formato::classificar::{Tipo, classificar};
use crate::formato::guia::Guia;
use crate::formato::xtream::{self, Conta};
use crate::formato::{Canal, Fonte, eh_adulto, letra, m3u, normalizar};
use crate::notas::{separar_ano, separar_numero};
use crate::rede;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Titulo {
    pub nome: Box<str>,
    pub ano: Box<str>,
    pub tipo: TipoTitulo,
    pub capa: Option<Box<str>>,
    /// Categorias vindas da própria lista; veja `acervo::marca`.
    pub marcas: u8,
    origem: Origem,
    /// O mesmo título em outro arquivo ou outra lista, com mais episódios e fontes.
    outras: Vec<Outra>,
}

/// Quantas versões repetidas são abertas junto com o título.
const MAXIMO_OUTRAS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Outra {
    nome: Box<str>,
    ano: Box<str>,
    origem: Origem,
}

/// De onde vêm os vídeos do título; só são buscados quando ele é aberto.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Origem {
    Saimo(Arc<str>),
    /// Arquivo único de animes ou doramas.
    Reunido(Arc<str>),
    Xtream {
        conta: Arc<Conta>,
        id: Box<str>,
        extensao: Box<str>,
    },
    Direto(Vec<Versao>),
    Episodios(Arc<Vec<Episodio>>),
    Novelinha {
        inicio: Box<str>,
        episodios: u16,
        legendada: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conteudo {
    Filme(Vec<Versao>),
    Serie(Vec<Episodio>),
}

/// Pedaços entregues assim que ficam prontos, para a tela aparecer logo.
pub enum Parte {
    Canais(Vec<Canal>),
    Radios(Vec<Radio>),
    Guia(Guia),
    Destaques(Vec<(String, Vec<Destaque>)>),
    Titulos(Vec<Titulo>),
    Fichas(Arc<Fichas>),
    Detalhes(Detalhes),
    /// Lista que não abriu, com o motivo.
    Aviso(String),
}

/// Lê os textos das listas e anota quais foram usados.
struct Leitor {
    /// Só do disco, para a tela aparecer sem esperar a rede.
    so_copias: bool,
    usados: Mutex<Vec<String>>,
}

impl Leitor {
    fn novo(so_copias: bool) -> Self {
        Self {
            so_copias,
            usados: Mutex::default(),
        }
    }

    fn texto(&self, url: &str) -> io::Result<String> {
        self.usados.lock().unwrap().push(url.to_string());
        match dados::ler_copia(url) {
            Some(t) => Ok(t),
            None if self.so_copias => Err(rede::falha("sem cópia guardada")),
            None => rede::texto_guardado(url),
        }
    }

    /// Confere com os servidores o que foi lido; `true` quando algo mudou.
    fn conferir(self) -> bool {
        let usados = Mutex::new(self.usados.into_inner().unwrap());
        let mudou = AtomicBool::new(false);
        thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while let Some(u) = { usados.lock().unwrap().pop() } {
                        if rede::atualizar_copia(&u).is_ok_and(|t| t.is_some()) {
                            mudou.store(true, Relaxed);
                        }
                    }
                });
            }
        });
        mudou.into_inner()
    }
}

fn com_barra(url: &str) -> Option<String> {
    let u = url.trim();
    (!u.is_empty()).then(|| {
        if u.ends_with('/') {
            u.to_string()
        } else {
            format!("{u}/")
        }
    })
}

/// Carrega tudo, avisando a cada parte. Volta quando acabou.
///
/// O que já foi baixado antes aparece na hora; depois, só o que mudou no servidor é refeito.
/// Canais, rádios e títulos chegam já juntos com os das listas anteriores, na ordem das listas.
/// Os canais dos addons vêm por último.
pub fn carregar(listas: &[Lista], addons: &[Addon], adulto: bool, enviar: &(impl Fn(Parte) + Sync)) {
    let canais = Mutex::new(vec![Vec::new(); listas.len() + addons.len()]);
    let radios = Mutex::new(vec![Vec::new(); listas.len()]);
    let titulos = Mutex::new(vec![Vec::new(); listas.len()]);
    let fichas: Mutex<Option<Arc<Fichas>>> = Mutex::default();
    thread::scope(|s| {
        for (i, l) in listas.iter().enumerate() {
            let (titulos, fichas) = (&titulos, &fichas);
            let juntar = {
                let (canais, radios) = (&canais, &radios);
                move |p: Parte| match p {
                    Parte::Canais(c) => juntar_canais(canais, i, c, enviar),
                    Parte::Radios(r) => {
                        let mut v = radios.lock().unwrap();
                        v[i] = r;
                        let mut vistos = HashSet::new();
                        let mut todas = v.concat();
                        todas.retain(|r: &Radio| vistos.insert(r.nome.clone()));
                        enviar(Parte::Radios(todas));
                    }
                    Parte::Titulos(t) => {
                        let mut v = titulos.lock().unwrap();
                        v[i].extend(t);
                        let f = fichas.lock().unwrap().clone();
                        enviar(Parte::Titulos(em_ordem(&v, f.as_deref())));
                    }
                    Parte::Fichas(f) => {
                        *fichas.lock().unwrap() = Some(Arc::clone(&f));
                        enviar(Parte::Fichas(Arc::clone(&f)));
                        // Com os números do TMDB, dá para reconhecer mais versões do mesmo filme.
                        let v = titulos.lock().unwrap();
                        if v.iter().any(|v| !v.is_empty()) {
                            enviar(Parte::Titulos(em_ordem(&v, Some(&f))));
                        }
                    }
                    outra => enviar(outra),
                }
            };
            s.spawn(move || {
                let copias = Leitor::novo(true);
                let mostrou = AtomicBool::new(false);
                uma(l, adulto, &copias, &|p| {
                    if !matches!(p, Parte::Aviso(_)) {
                        mostrou.store(true, Relaxed);
                        juntar(p);
                    }
                });
                if mostrou.into_inner() {
                    if !copias.conferir() {
                        return;
                    }
                    titulos.lock().unwrap()[i].clear();
                }
                uma(l, adulto, &Leitor::novo(false), &juntar);
            });
        }
        for (i, a) in addons.iter().enumerate().filter(|a| a.1.ligado && a.1.tem_canais()) {
            let canais = &canais;
            s.spawn(move || {
                let ler = |leitor: &Leitor| a.canais(adulto, |u| leitor.texto(u));
                let copias = Leitor::novo(true);
                let lugar = listas.len() + i;
                if let Ok(c) = ler(&copias) {
                    juntar_canais(canais, lugar, c, enviar);
                    if !copias.conferir() {
                        return;
                    }
                }
                match ler(&Leitor::novo(false)) {
                    Ok(c) => juntar_canais(canais, lugar, c, enviar),
                    Err(e) => avisar(&format!("os canais de “{}”", a.nome), Err(e), enviar),
                }
            });
        }
    });
}

/// Troca os canais de uma lista ou addon e entrega todos juntos.
fn juntar_canais(canais: &Mutex<Vec<Vec<Canal>>>, i: usize, novos: Vec<Canal>, enviar: &(impl Fn(Parte) + Sync)) {
    let mut v = canais.lock().unwrap();
    v[i] = novos;
    let mut todos = Vec::new();
    for c in v.iter() {
        catalogo::juntar(&mut todos, c.clone());
    }
    enviar(Parte::Canais(todos));
}

/// O nome sem o que só diz qual é a versão, com os números romanos trocados: "Superman IV Dublado"
/// e "Superman 4" ficam iguais. O ano vem do nome quando a lista não o informa.
fn obra(nome: &str, ano: &str) -> (String, Option<i32>) {
    const VERSAO: [&str; 18] = [
        "dublado",
        "dublada",
        "dub",
        "legendado",
        "legendada",
        "leg",
        "dual",
        "audio",
        "nacional",
        "4k",
        "uhd",
        "hdr",
        "hd",
        "fhd",
        "2160p",
        "1080p",
        "720p",
        "l",
    ];
    const ROMANOS: [&str; 14] = [
        "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii", "xiii", "xiv", "xv",
    ];
    let (sem_ano, no_nome) = separar_ano(nome);
    let limpo = normalizar(separar_numero(sem_ano).0);
    let mut p: Vec<String> = limpo.split(' ').map(String::from).collect();
    while p.len() > 1 && VERSAO.contains(&p[p.len() - 1].as_str()) {
        p.pop();
    }
    for x in p.iter_mut().skip(1) {
        if let Some(i) = ROMANOS.iter().position(|r| r == x) {
            *x = (i + 2).to_string();
        }
    }
    (p.join(" "), no_nome.parse().or(ano.trim().parse()).ok())
}

/// Em ordem alfabética, com as versões do mesmo título reunidas em um só.
///
/// Filmes são o mesmo pelo número do TMDB ou pelo nome com o ano; séries, só pelo nome, porque uma
/// temporada pode vir como título à parte.
fn em_ordem(listas: &[Vec<Titulo>], fichas: Option<&Fichas>) -> Vec<Titulo> {
    struct Grupo {
        titulo: Titulo,
        codigo: Option<u32>,
        ano: Option<i32>,
    }
    let perto = |a: Option<i32>, b: Option<i32>| a.zip(b).is_none_or(|(a, b)| (a - b).abs() <= 1);
    let mut por_codigo: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut por_nome: HashMap<(bool, String), Vec<usize>> = HashMap::new();
    let mut nomes: HashSet<(bool, &str)> = HashSet::new();
    let mut v: Vec<Grupo> = Vec::new();
    for t in listas.iter().flatten() {
        let serie = t.tipo.eh_serie();
        let codigo = fichas.and_then(|f| f.codigo(t.tipo, &t.nome));
        let (nome, ano) = obra(&t.nome, &t.ano);
        let do_codigo = codigo.filter(|_| !serie).and_then(|c| por_codigo.get(&c));
        let achado = do_codigo
            .and_then(|g| g.iter().copied().find(|&i| perto(v[i].ano, ano)))
            .or_else(|| {
                por_nome.get(&(serie, nome.clone()))?.iter().copied().find(|&i| {
                    let g = &v[i];
                    let outro = g.codigo.zip(codigo).is_some_and(|(a, b)| a != b);
                    // Dois filmes sem ano podem ter o mesmo nome; nas séries é bem mais raro.
                    !outro
                        && perto(g.ano, ano)
                        && (serie || g.titulo.nome == t.nome || g.ano.is_some() && ano.is_some())
                })
            });
        let i = match achado {
            Some(i) => {
                let g = &mut v[i];
                g.codigo = g.codigo.or(codigo);
                g.ano = g.ano.or(ano);
                g.titulo
                    .somar(t.clone(), |n| fichas.is_some_and(|f| f.codigo(t.tipo, n).is_some()));
                i
            }
            // Outro título de mesmo nome: a tela os distingue só pelo nome, e fica o primeiro.
            None if nomes.contains(&t.chave()) => continue,
            None => {
                v.push(Grupo {
                    titulo: t.clone(),
                    codigo,
                    ano,
                });
                v.len() - 1
            }
        };
        nomes.insert(t.chave());
        let anotar = |g: &mut Vec<usize>| {
            if !g.contains(&i) {
                g.push(i);
            }
        };
        if let Some(c) = codigo.filter(|_| !serie) {
            anotar(por_codigo.entry(c).or_default());
        }
        anotar(por_nome.entry((serie, nome)).or_default());
    }
    let mut v: Vec<Titulo> = v.into_iter().map(|g| g.titulo).collect();
    v.sort_by_cached_key(|t| normalizar(&t.nome));
    v
}

/// O título com este nome, mesmo que seja o de uma das versões reunidas nele.
pub fn achar<'a>(titulos: &'a [Titulo], tipo: TipoTitulo, nome: &str) -> Option<&'a Titulo> {
    let chave = (tipo.eh_serie(), nome);
    titulos.iter().find(|t| t.chave() == chave).or_else(|| {
        let tem = |t: &&Titulo| t.tipo.eh_serie() == chave.0 && t.outras.iter().any(|o| &*o.nome == nome);
        titulos.iter().find(tem)
    })
}

fn uma(l: &Lista, adulto: bool, leitor: &Leitor, enviar: &(impl Fn(Parte) + Sync)) {
    let (nome, r) = match l {
        Lista::Saimo { canais, filmes } => {
            let (c, f) = (com_barra(canais), com_barra(filmes));
            thread::scope(|s| {
                if let Some(c) = &c {
                    s.spawn(|| avisar("canais", canais_saimo(c, adulto, leitor, enviar), enviar));
                }
                if let Some(f) = &f {
                    s.spawn(|| avisar("filmes e séries", filmes_saimo(f, leitor, enviar), enviar));
                }
            });
            return;
        }
        Lista::Link { nome, url } => (
            nome,
            match Conta::do_link(url) {
                Some(c) => xtream(c, url, adulto, leitor, enviar),
                None => leitor.texto(url).map(|t| ler_m3u(&t, adulto, enviar)),
            },
        ),
        Lista::Arquivo { nome, caminho } => (
            nome,
            fs::read(caminho)
                .map(|b| ler_m3u(&String::from_utf8_lossy(&b), adulto, enviar))
                .map_err(|_| rede::falha("o arquivo não foi encontrado")),
        ),
    };
    avisar(nome, r, enviar);
}

fn avisar(nome: &str, r: io::Result<()>, enviar: &(impl Fn(Parte) + Sync)) {
    if let Err(e) = r {
        enviar(Parte::Aviso(format!("Não foi possível abrir {nome}: {e}.")));
    }
}

/// A lista principal; quando só existe a versão cifrada do Saimo, explica.
fn principal(leitor: &Leitor, base: &str, arquivo: &str) -> io::Result<String> {
    leitor.texto(&format!("{base}{arquivo}")).map_err(|e| {
        if !leitor.so_copias && rede::texto(&format!("{base}c/k")).is_ok() {
            rede::falha("esta lista é cifrada e só abre nos aplicativos do Saimo")
        } else {
            e
        }
    })
}

fn canais_saimo(base: &str, adulto: bool, leitor: &Leitor, enviar: &(impl Fn(Parte) + Sync)) -> io::Result<()> {
    let opcional = |n: &str| leitor.texto(&format!("{base}{n}")).ok();
    let mut canais = catalogo::ler(&principal(leitor, base, "catalogo.txt")?);
    if let Some(t) = opcional("canais.txt") {
        catalogo::juntar(&mut canais, m3u::canais(m3u::ler_entradas(&t)));
    }
    if adulto && let Some(t) = opcional("restritos.txt") {
        catalogo::juntar(&mut canais, catalogo::ler(&t));
    }
    enviar(Parte::Canais(sem_adulto(canais, adulto)));
    if let Some(t) = opcional("radios.txt") {
        enviar(Parte::Radios(catalogo::ler_radios(&t)));
    }
    if let Some(g) = opcional("guia.txt") {
        // O guia muda o dia todo: sem rede, a cópia ainda ajuda por algumas horas.
        if let Some(e) = opcional("epg.json").or_else(|| opcional("epg-leve.json")) {
            enviar(Parte::Guia(Guia::montar(&g, &e)));
        }
    }
    Ok(())
}

fn sem_adulto(mut c: Vec<Canal>, adulto: bool) -> Vec<Canal> {
    if !adulto {
        c.retain(|c| c.categoria != "Adulto" && !eh_adulto(&c.categoria, &c.nome));
    }
    c
}

fn filmes_saimo(base: &str, leitor: &Leitor, enviar: &(impl Fn(Parte) + Sync)) -> io::Result<()> {
    let opcional = |n: &str| leitor.texto(&format!("{base}{n}")).ok();
    let indice = Indice::ler(&principal(leitor, base, "indice.txt")?);
    if let Some(t) = opcional("destaques.txt") {
        enviar(Parte::Destaques(acervo::destaques(&t)));
    }
    let origem: Arc<str> = base.into();
    let mut titulos: Vec<Titulo> = Vec::new();
    let mut novo = |nome: &str, ano: &str, tipo: TipoTitulo, origem| {
        titulos.push(Titulo {
            nome: nome.into(),
            ano: ano.into(),
            tipo,
            capa: None,
            marcas: tipo.marca(),
            origem,
            outras: Vec::new(),
        });
    };
    match opcional("busca.txt") {
        Some(t) => {
            for l in acervo::busca(&t) {
                novo(l.titulo, l.ano, l.tipo, Origem::Saimo(Arc::clone(&origem)));
            }
        }
        // Sem o arquivo de busca, os títulos saem das listas por letra.
        None => {
            for &(l, filmes, series) in &indice.letras {
                for (n, tipo, prefixo) in [
                    (filmes, TipoTitulo::Filme, "filmes"),
                    (series, TipoTitulo::Serie, "series"),
                ] {
                    if n == 0 {
                        continue;
                    }
                    for linha in opcional(&por_letra(prefixo, l)).unwrap_or_default().lines() {
                        let mut p = linha.split('\t');
                        let Some(nome) = p.next().filter(|n| !n.is_empty() && !n.starts_with("# ")) else {
                            continue;
                        };
                        let ano = p.next().filter(|_| tipo.eh_serie()).unwrap_or("");
                        novo(nome, ano, tipo, Origem::Saimo(Arc::clone(&origem)));
                    }
                }
            }
        }
    }
    for (arquivo, tipo) in [
        ("redeflix/links-animes.txt", TipoTitulo::Anime),
        ("redeflix/links-doramas.txt", TipoTitulo::Dorama),
    ] {
        let url: Arc<str> = format!("{base}{arquivo}").into();
        if let Some(t) = opcional(arquivo) {
            for (nome, ano) in acervo::cabecalhos(&t) {
                novo(nome, ano, tipo, Origem::Reunido(Arc::clone(&url)));
            }
        }
    }
    let novelinhas = opcional("novelinhas.txt").unwrap_or_default();
    let novelinhas = acervo::novelinhas(&novelinhas);
    for n in &novelinhas {
        titulos.push(Titulo {
            nome: n.titulo.into(),
            ano: "".into(),
            tipo: TipoTitulo::Serie,
            capa: n.capa.map(Into::into),
            marcas: marca::NOVELA,
            origem: Origem::Novelinha {
                inicio: n.inicio.as_str().into(),
                episodios: n.episodios,
                legendada: n.legendada,
            },
            outras: Vec::new(),
        });
    }
    enviar(Parte::Titulos(unir(titulos)));
    let mut fichas = opcional("fichas.txt").unwrap_or_default();
    if !fichas.is_empty() && !fichas.ends_with('\n') {
        fichas.push('\n');
    }
    fichas.extend(novelinhas.iter().map(Fichas::linha_de_novelinha));
    enviar(Parte::Fichas(Arc::new(Fichas::ler(fichas))));
    let (d, c) = (opcional("detalhes.txt"), opcional("categorias.txt"));
    if d.is_some() || c.is_some() {
        enviar(Parte::Detalhes(Detalhes::ler(
            &d.unwrap_or_default(),
            &c.unwrap_or_default(),
        )));
    }
    Ok(())
}

/// O mesmo anime ou dorama vem na lista de séries e no arquivo próprio dele: vira um título só,
/// com os episódios e as fontes dos dois.
fn unir(titulos: Vec<Titulo>) -> Vec<Titulo> {
    let mut onde: HashMap<String, Vec<usize>> = HashMap::new();
    let mut v: Vec<Titulo> = Vec::with_capacity(titulos.len());
    for t in titulos {
        if !t.tipo.eh_serie() {
            v.push(t);
            continue;
        }
        let iguais = onde.entry(normalizar(&t.nome)).or_default();
        let ano = |a: &str| a.parse::<i32>().ok();
        let par = iguais.iter().copied().find(|&i| {
            let x: &Titulo = &v[i];
            let perto = ano(&x.ano).zip(ano(&t.ano)).is_none_or(|(a, b)| (a - b).abs() <= 1);
            perto && x.outras.is_empty() && x.origem != t.origem
        });
        match par {
            Some(i) => {
                let x = &mut v[i];
                x.marcas |= t.marcas;
                x.capa = x.capa.take().or(t.capa);
                x.outras.push(Outra {
                    nome: t.nome,
                    ano: t.ano,
                    origem: t.origem,
                });
            }
            None => {
                iguais.push(v.len());
                v.push(t);
            }
        }
    }
    v
}

fn somar_versoes(v: &mut Vec<Versao>, outras: Vec<Versao>) {
    for versao in outras {
        match v.iter_mut().find(|v| v.nome == versao.nome) {
            Some(v) => {
                for f in versao.fontes {
                    if !v.fontes.iter().any(|x| x.url == f.url) {
                        v.fontes.push(f);
                    }
                }
            }
            None => v.push(versao),
        }
    }
}

/// Quando a lista não diz a versão, o nome do título costuma dizer.
fn batizar(mut v: Vec<Versao>, nome: &str) -> Vec<Versao> {
    let n = normalizar(nome);
    let tem = |p: &[&str]| n.split(' ').any(|x| p.contains(&x));
    let certa = if tem(&["legendado", "legendada", "leg"]) {
        "Legendado"
    } else if tem(&["dublado", "dublada", "dub"]) {
        "Dublado"
    } else {
        return v;
    };
    for x in v.iter_mut().filter(|x| x.nome == "Assistir") {
        x.nome = certa;
    }
    v
}

/// Acrescenta os episódios e as fontes que faltam.
fn somar_episodios(v: &mut Vec<Episodio>, outros: Vec<Episodio>) {
    for e in outros {
        let Some(x) = v
            .iter_mut()
            .find(|x| (x.temporada, x.numero) == (e.temporada, e.numero))
        else {
            v.push(e);
            continue;
        };
        somar_versoes(&mut x.versoes, e.versoes);
    }
    v.sort_by_key(|e| (e.temporada, e.numero));
}

fn por_letra(prefixo: &str, l: char) -> String {
    if l == '#' {
        format!("{prefixo}-%23.txt")
    } else {
        format!("{prefixo}-{l}.txt")
    }
}

fn ler_m3u(texto: &str, adulto: bool, enviar: &(impl Fn(Parte) + Sync)) {
    let mut canais = Vec::new();
    let mut filmes: Vec<Titulo> = Vec::new();
    let mut onde: HashMap<(bool, String), usize> = HashMap::new();
    let mut episodios: Vec<Vec<Episodio>> = Vec::new();
    for e in m3u::ler_entradas(texto) {
        if !adulto && eh_adulto(e.grupo.as_deref().unwrap_or(""), &e.nome) {
            continue;
        }
        let c = classificar(&e);
        let versao = Versao {
            nome: if c.legendado { "Legendado" } else { "Dublado" },
            fontes: vec![e.fonte.clone()],
        };
        let (temporada, numero) = match c.tipo {
            Tipo::Canal => {
                canais.push(e);
                continue;
            }
            Tipo::Filme => (0, 0),
            Tipo::Episodio { temporada, episodio } => (temporada, episodio),
        };
        let serie = matches!(c.tipo, Tipo::Episodio { .. });
        let ano = c.ano.map(|a| a.to_string()).unwrap_or_default();
        let i = *onde
            .entry((serie, format!("{} {ano}", normalizar(&c.titulo))))
            .or_insert_with(|| {
                filmes.push(Titulo {
                    nome: c.titulo.as_str().into(),
                    ano: ano.as_str().into(),
                    tipo: if serie { TipoTitulo::Serie } else { TipoTitulo::Filme },
                    capa: e.logo.as_deref().map(Into::into),
                    marcas: 0,
                    origem: Origem::Direto(Vec::new()),
                    outras: Vec::new(),
                });
                episodios.push(Vec::new());
                filmes.len() - 1
            });
        let versoes = if serie {
            let lista = &mut episodios[i];
            let p = lista
                .iter()
                .position(|x| (x.temporada, x.numero) == (temporada, numero));
            let p = p.unwrap_or_else(|| {
                lista.push(Episodio {
                    temporada,
                    numero,
                    nome: String::new(),
                    versoes: Vec::new(),
                });
                lista.len() - 1
            });
            &mut lista[p].versoes
        } else if let Origem::Direto(v) = &mut filmes[i].origem {
            v
        } else {
            continue;
        };
        match versoes.iter_mut().find(|v| v.nome == versao.nome) {
            Some(v) => v.fontes.extend(versao.fontes),
            None => versoes.push(versao),
        }
    }
    for (t, mut e) in filmes.iter_mut().zip(episodios) {
        if t.tipo.eh_serie() {
            e.sort_by_key(|e| (e.temporada, e.numero));
            t.origem = Origem::Episodios(Arc::new(e));
        }
    }
    enviar(Parte::Canais(m3u::canais(canais)));
    if !filmes.is_empty() {
        enviar(Parte::Titulos(filmes));
    }
}

fn xtream(c: Conta, link: &str, adulto: bool, leitor: &Leitor, enviar: &(impl Fn(Parte) + Sync)) -> io::Result<()> {
    let pegar = |acao: &str| leitor.texto(&c.api(acao));
    let canais = pegar("get_live_streams").and_then(|t| {
        let g = pegar("get_live_categories").unwrap_or_default();
        c.canais(&g, &t)
            .map_err(|_| rede::falha("resposta inesperada do servidor"))
    });
    match canais {
        Ok(v) if !v.is_empty() => enviar(Parte::Canais(sem_adulto(v, adulto))),
        // Servidores sem a API ainda entregam a lista em M3U, com tudo dentro.
        _ => return leitor.texto(link).map(|t| ler_m3u(&t, adulto, enviar)),
    }
    let c = Arc::new(c);
    for (acao, grupos, tipo) in [
        ("get_vod_streams", "get_vod_categories", TipoTitulo::Filme),
        ("get_series", "get_series_categories", TipoTitulo::Serie),
    ] {
        let Ok(t) = leitor.texto(&c.api(acao)) else {
            continue;
        };
        let grupos = xtream::ler_categorias(&leitor.texto(&c.api(grupos)).unwrap_or_default());
        let itens: Vec<xtream::Item> = serde_json::from_str(&t).unwrap_or_default();
        let titulos = itens
            .into_iter()
            .filter(|i| !i.id.is_empty() && !i.nome.trim().is_empty())
            .filter(|i| adulto || !eh_adulto(grupos.get(&i.categoria).map_or("", |g| g), &i.nome))
            .map(|i| Titulo {
                nome: i.nome.trim().into(),
                ano: "".into(),
                tipo,
                capa: i.logo.starts_with("http").then(|| i.logo.into()),
                marcas: 0,
                outras: Vec::new(),
                origem: Origem::Xtream {
                    conta: Arc::clone(&c),
                    id: i.id.into(),
                    extensao: if i.extensao.is_empty() {
                        "mp4".into()
                    } else {
                        i.extensao.into()
                    },
                },
            })
            .collect();
        enviar(Parte::Titulos(titulos));
    }
    Ok(())
}

impl Titulo {
    #[cfg(test)]
    pub fn de_teste(nome: &str, tipo: TipoTitulo) -> Self {
        Self {
            nome: nome.into(),
            ano: "".into(),
            tipo,
            capa: None,
            marcas: 0,
            origem: Origem::Direto(Vec::new()),
            outras: Vec::new(),
        }
    }

    /// Identifica o título entre listas e entre aberturas do app.
    pub fn chave(&self) -> (bool, &str) {
        (self.tipo.eh_serie(), &self.nome)
    }

    /// Busca os vídeos do título.
    pub fn abrir(&self) -> io::Result<Conteudo> {
        let abrir = |o: &Origem, nome: &str, ano: &str| match o.abrir(nome, ano, self.tipo) {
            Ok(Conteudo::Filme(v)) if !self.outras.is_empty() => Ok(Conteudo::Filme(batizar(v, nome))),
            r => r,
        };
        let mut partes = thread::scope(|s| {
            let outras: Vec<_> = self
                .outras
                .iter()
                .take(MAXIMO_OUTRAS)
                .map(|o| s.spawn(|| abrir(&o.origem, &o.nome, &o.ano)))
                .collect();
            let mut v = vec![abrir(&self.origem, &self.nome, &self.ano)];
            v.extend(outras.into_iter().filter_map(|t| t.join().ok()));
            v
        });
        // Basta uma abrir.
        let primeira = partes.iter().position(Result::is_ok).unwrap_or(0);
        let mut tudo = partes.swap_remove(primeira)?;
        for p in partes.into_iter().flatten() {
            match (&mut tudo, p) {
                (Conteudo::Serie(a), Conteudo::Serie(b)) => somar_episodios(a, b),
                (Conteudo::Filme(a), Conteudo::Filme(b)) => somar_versoes(a, b),
                _ => {}
            }
        }
        Ok(tudo)
    }

    /// Outros nomes pelos quais este título já apareceu.
    pub fn apelidos(&self) -> impl Iterator<Item = &str> {
        self.outras.iter().map(|o| &*o.nome).filter(|n| **n != *self.nome)
    }

    /// Junta outra versão. O nome que fica é o que tem ficha e, entre eles, o mais curto.
    fn somar(&mut self, t: Titulo, com_ficha: impl Fn(&str) -> bool) {
        let peso = |n: &str| (!com_ficha(n), n.chars().count());
        let (mut fica, sai) = if peso(&t.nome) < peso(&self.nome) {
            let antes = std::mem::replace(self, t);
            (std::mem::take(&mut self.outras), antes)
        } else {
            (std::mem::take(&mut self.outras), t)
        };
        self.marcas |= sai.marcas;
        self.capa = self.capa.take().or(sai.capa);
        if self.ano.is_empty() {
            self.ano.clone_from(&sai.ano);
        }
        fica.push(Outra {
            nome: sai.nome,
            ano: sai.ano,
            origem: sai.origem,
        });
        fica.extend(sai.outras);
        self.outras = fica;
    }
}

impl Origem {
    fn abrir(&self, nome: &str, ano: &str, tipo: TipoTitulo) -> io::Result<Conteudo> {
        let vazio = || rede::falha("este título não tem vídeo na lista");
        let conteudo = match self {
            Self::Direto(v) => Conteudo::Filme(v.clone()),
            Self::Episodios(e) => Conteudo::Serie(e.to_vec()),
            Self::Novelinha {
                inicio,
                episodios,
                legendada,
            } => Conteudo::Serie(acervo::episodios_novelinha(inicio, *episodios, *legendada)),
            Self::Xtream { conta, id, extensao } => {
                if tipo.eh_serie() {
                    let t = rede::texto_guardado(&conta.api(&format!("get_series_info&series_id={id}")))?;
                    Conteudo::Serie(
                        conta
                            .episodios(&t)
                            .map_err(|_| rede::falha("resposta inesperada do servidor"))?,
                    )
                } else {
                    Conteudo::Filme(conta.filme(id, extensao))
                }
            }
            Self::Reunido(url) => {
                let base = url.split("redeflix/").next().unwrap_or("");
                let indice = Indice::ler(&rede::texto_guardado(&format!("{base}indice.txt")).unwrap_or_default());
                Conteudo::Serie(acervo::episodios(&rede::texto_guardado(url)?, nome, ano, &indice))
            }
            Self::Saimo(base) => {
                let pegar = |n: String| rede::texto_guardado(&format!("{base}{n}"));
                let indice = Indice::ler(&pegar("indice.txt".into())?);
                let l = letra(nome);
                if tipo.eh_serie() {
                    let n = acervo::pedaco(&pegar(por_letra("series", l))?, nome, ano).ok_or_else(vazio)?;
                    let t = pegar(por_letra("series", l).replace(".txt", &format!("-{n}.txt")))?;
                    Conteudo::Serie(acervo::episodios(&t, nome, ano, &indice))
                } else {
                    Conteudo::Filme(acervo::filme(&pegar(por_letra("filmes", l))?, nome, &indice))
                }
            }
        };
        match &conteudo {
            Conteudo::Filme(v) if v.is_empty() => Err(vazio()),
            Conteudo::Serie(e) if e.is_empty() => Err(vazio()),
            _ => Ok(conteudo),
        }
    }
}

/// Apaga do disco as cópias das listas e as imagens; as que continuam em uso voltam ao recarregar.
pub fn limpar() {
    dados::limpar_copias(&HashSet::new());
    crate::imagens::limpar();
}

/// Fonte de uma rádio.
pub fn fonte_radio(r: &Radio) -> Fonte {
    Fonte::nova(r.url.clone())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn anime_repetido_vira_um_titulo() {
        let t = |nome: &str, ano: &str, tipo: TipoTitulo, n: u16| Titulo {
            nome: nome.into(),
            ano: ano.into(),
            tipo,
            capa: None,
            marcas: tipo.marca(),
            origem: Origem::Novelinha {
                inicio: format!("http://x/{n}-").into(),
                episodios: n,
                legendada: false,
            },
            outras: Vec::new(),
        };
        let v = unir(vec![
            t("Pokémon", "1997", TipoTitulo::Serie, 2),
            t("Pokémon", "2023", TipoTitulo::Serie, 1),
            t("pokemon", "1998", TipoTitulo::Anime, 3),
            t("Pokémon", "1997", TipoTitulo::Filme, 1),
        ]);
        assert_eq!(v.len(), 3);
        assert_eq!(
            (v[0].tipo, v[0].marcas, v[1].marcas),
            (TipoTitulo::Serie, marca::ANIME, 0)
        );
        let Ok(Conteudo::Serie(e)) = v[0].abrir() else {
            panic!("série")
        };
        assert_eq!(e.len(), 3);
        assert_eq!((e[0].versoes[0].fontes.len(), e[2].versoes[0].fontes.len()), (2, 1));
    }

    #[test]
    fn versoes_do_mesmo_filme_viram_um() {
        assert_eq!(
            obra("Superman IV Dublado (1987)", ""),
            ("superman 4".into(), Some(1987))
        );
        assert_eq!(obra("V", "2009"), ("v".into(), Some(2009)));
        assert_eq!(obra("Rocky V 4K", ""), ("rocky 5".into(), None));
        let filme = |nome: &str, ano: &str, url: &str| Titulo {
            ano: ano.into(),
            origem: Origem::Direto(vec![Versao {
                nome: "Assistir",
                fontes: vec![Fonte::nova(url)],
            }]),
            ..Titulo::de_teste(nome, TipoTitulo::Filme)
        };
        let listas = [
            vec![
                filme("Superman IV: Em Busca da Paz", "1987", "http://a"),
                filme("Superman 4 Legendado", "", "http://b"),
                filme("Duna", "1984", "http://c"),
                filme("Rocky V", "1990", "http://d"),
            ],
            vec![
                filme("Rocky 5 Dublado", "1990", "http://e"),
                filme("Duna", "2021", "http://f"),
                filme("Rocky V", "1990", "http://d"),
                filme("Outro", "", "http://g"),
                filme("Outro Legendado", "", "http://h"),
            ],
        ];
        let f = Fichas::ler(
            "f\tSuperman IV: Em Busca da Paz\t9411\tx\tAção\nf\tSuperman 4 Legendado\t9411\tx\tAção\n".into(),
        );
        let v = em_ordem(&listas, Some(&f));
        let nomes: Vec<&str> = v.iter().map(|t| &*t.nome).collect();
        // Sem ano nem número, não dá para saber se é o mesmo filme.
        assert_eq!(
            nomes,
            ["Duna", "Outro", "Outro Legendado", "Rocky V", "Superman 4 Legendado"]
        );
        let Ok(Conteudo::Filme(x)) = v[3].abrir() else { panic!() };
        assert_eq!(
            x.iter().map(|v| (v.nome, v.fontes.len())).collect::<Vec<_>>(),
            [("Assistir", 1), ("Dublado", 1)]
        );
        assert_eq!(v[0].ano.as_ref(), "1984");
        let t = achar(&v, TipoTitulo::Filme, "Superman IV: Em Busca da Paz").unwrap();
        assert_eq!(
            (&*t.nome, &*t.ano, t.apelidos().count()),
            ("Superman 4 Legendado", "1987", 1)
        );
        // Antes das fichas chegarem, só o nome ajuda.
        assert_eq!(em_ordem(&listas, None).len(), 6);
    }

    #[test]
    fn m3u_vira_canais_filmes_e_series() {
        let partes = Mutex::new(Vec::new());
        ler_m3u(
            "#EXTM3U\n#EXTINF:-1 group-title=\"Abertos\",Canal Um\nhttp://x/1.ts\n\
             #EXTINF:-1 group-title=\"FILMES | AÇÃO\" tvg-logo=\"http://x/c.jpg\",Porto Sombrio (2025)\nhttp://x/movie/u/s/2.mp4\n\
             #EXTINF:-1 group-title=\"SERIES\",Orbita Nove S01E02\nhttp://x/series/u/s/4.mp4\n\
             #EXTINF:-1 group-title=\"SERIES\",Orbita Nove S01E01\nhttp://x/series/u/s/3.mp4\n",
            false,
            &|p| partes.lock().unwrap().push(p),
        );
        let p = partes.into_inner().unwrap();
        let [Parte::Canais(c), Parte::Titulos(t)] = &p[..] else {
            panic!("partes inesperadas")
        };
        assert_eq!(c.len(), 1);
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].tipo, &*t[0].ano), (TipoTitulo::Filme, "2025"));
        assert_eq!(t[0].capa.as_deref(), Some("http://x/c.jpg"));
        let Ok(Conteudo::Serie(e)) = t[1].abrir() else {
            panic!("série")
        };
        assert_eq!(e.iter().map(|e| e.numero).collect::<Vec<_>>(), [1, 2]);
    }
}
