//! O que os filtros de Filmes e Séries sabem de cada título.
//!
//! Com a chave do TMDB, gênero, ano, nota e categoria vêm de lá; a ficha da lista só completa o que
//! ele não tem. São dezenas de milhares de títulos: primeiro os mais votados de cada ano, vinte por
//! pedido, e um a um só o que sobrar. Tudo fica em um arquivo e só volta a ser pedido quando vence.

use crate::biblioteca::Titulo;
use crate::formato::acervo::{Detalhes, Fichas, marca};
use crate::formato::normalizar;
use crate::notas::{self, Busca, Candidato, Procurado, separar_ano, separar_numero};
use crate::{dados, trancar};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, ErrorKind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ARQUIVO: &str = "filtros-tmdb1";
/// Dias até perguntar de novo, e até esquecer o que saiu das listas.
const VENCE: u32 = 60;
const ESQUECE: u32 = 170;
/// Com menos votos, a nota não diz nada: um só voto faria um 10.
const VOTOS: u32 = 10;
/// O TMDB aceita uns 40 pedidos por segundo; aqui são no máximo 15.
/// Duas conexões é o que o app mantém abertas por servidor.
const LINHAS: usize = 2;
const PASSO: Duration = Duration::from_millis(130);
/// Títulos de um ano que compensam ler as páginas dele em vez de perguntar um a um.
const COMPENSA: usize = 20;
/// Páginas seguidas que podem render menos de um título cada.
const PACIENCIA: usize = 5;
/// O TMDB não passa desta página.
const ULTIMA: u32 = 500;
/// De quanto em quanto tempo o que já chegou é guardado e mostrado.
const MOSTRAR: Duration = Duration::from_secs(60);

/// O que os filtros e as ordens usam de um título.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Visto {
    /// 0 quando não se sabe.
    pub ano: u16,
    /// Vezes 10; 0 quando não há.
    pub nota: u8,
    pub popular: u16,
    pub marcas: u8,
}

/// Ano, nota, popularidade, marcas, gêneros (um bit para cada) e o dia em que chegou.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Registro(u16, u8, u16, u8, u32, u32);

/// Primeiro os filmes, depois as séries.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Filtros {
    /// Número e nome no TMDB; a posição é o bit em `Registro`.
    generos: Vec<(u32, String)>,
    titulos: [HashMap<u32, Registro>; 2],
    /// Dos títulos que a lista trouxe sem número: o número achado, ou 0, e o dia.
    nomes: [HashMap<String, (u32, u32)>; 2],
}

impl Filtros {
    pub fn vazio(&self) -> bool {
        self.titulos.iter().all(HashMap::is_empty)
    }

    fn registro(&self, t: &Titulo, codigo: Option<u32>) -> Option<&Registro> {
        let i = usize::from(t.tipo.eh_serie());
        let codigo = codigo.or_else(|| self.nomes[i].get(&*t.nome).map(|n| n.0))?;
        self.titulos[i].get(&codigo)
    }

    fn anotar(&mut self, serie: bool, c: &Candidato, hoje: u32) {
        let generos = c.generos().fold(0, |m, id| {
            m | self.generos.iter().position(|g| g.0 == id).map_or(0, |i| 1u32 << i)
        });
        let nota = if c.vote_count >= VOTOS { c.vote_average } else { 0.0 };
        self.titulos[usize::from(serie)].insert(
            c.id,
            Registro(
                c.ano().and_then(|a| a.try_into().ok()).unwrap_or(0),
                (nota * 10.0).round() as u8,
                c.popularity.round() as u16,
                marcas(serie, c),
                generos,
                hoje,
            ),
        );
    }

    fn nomear(&mut self, serie: bool, nome: String, codigo: u32, hoje: u32) {
        self.nomes[usize::from(serie)].insert(nome, (codigo, hoje));
    }

    /// Junta a lista de gêneros do TMDB. Um gênero que ele deixe de usar guarda o seu bit.
    fn conhecer(&mut self, novos: Vec<(u32, String)>) {
        for (id, nome) in novos {
            let nome = em_portugues(nome);
            match self.generos.iter().position(|g| g.0 == id) {
                Some(i) => self.generos[i].1 = nome,
                None if self.generos.len() < 32 => self.generos.push((id, nome)),
                None => {}
            }
        }
    }

    fn em_dia(&self, serie: bool, codigo: Option<u32>, nome: &str, hoje: u32) -> bool {
        let i = usize::from(serie);
        let vale = |dia: u32| hoje.saturating_sub(dia) < VENCE;
        let codigo = match (codigo, self.nomes[i].get(nome)) {
            (Some(c), _) => c,
            (None, Some(&(0, dia))) => return vale(dia),
            (None, Some(&(c, _))) => c,
            (None, None) => return false,
        };
        self.titulos[i].get(&codigo).is_some_and(|r| vale(r.5))
    }

    fn esquecer_antigos(&mut self, hoje: u32) {
        let fica = |dia: u32| hoje.saturating_sub(dia) < ESQUECE;
        self.titulos.iter_mut().for_each(|t| t.retain(|_, r| fica(r.5)));
        self.nomes.iter_mut().for_each(|n| n.retain(|_, x| fica(x.1)));
    }
}

/// O título para os filtros, com os gêneros separados por ", ". Sem `filtros`, vale só a ficha da lista.
pub fn ver(filtros: Option<&Filtros>, fichas: &Fichas, detalhes: &Detalhes, t: &Titulo) -> (Visto, String) {
    let d = detalhes.de(t.tipo, &t.nome);
    let mut v = Visto {
        ano: t.ano.parse().unwrap_or(d.ano),
        nota: d.nota,
        popular: d.popular,
        marcas: t.marcas | d.marcas,
    };
    let da_lista = || fichas.generos(t.tipo, &t.nome).unwrap_or_default();
    let Some(f) = filtros.filter(|f| !f.vazio()) else {
        return (v, da_lista());
    };
    let mut generos: Vec<&str> = Vec::new();
    if let Some(r) = f.registro(t, fichas.codigo(t.tipo, &t.nome)) {
        let ou = |novo: u16, antigo: u16| if novo == 0 { antigo } else { novo };
        v = Visto {
            ano: ou(r.0, v.ano),
            nota: ou(r.1.into(), v.nota.into()) as u8,
            popular: ou(r.2, v.popular),
            marcas: v.marcas | r.3,
        };
        generos.extend(
            (0..f.generos.len())
                .filter(|i| r.4 >> i & 1 == 1)
                .map(|i| &*f.generos[i].1),
        );
    }
    if !generos.is_empty() {
        return (v, generos.join(", "));
    }
    // Só os gêneros do TMDB entram no filtro; os inventados pela lista ficam de fora.
    let antigos = da_lista();
    let conhecidos = antigos.split(", ").filter_map(|g| {
        let g = if g == "TV" { "Cinema TV" } else { g };
        f.generos.iter().find(|x| x.1 == g).map(|x| &*x.1)
    });
    (v, conhecidos.collect::<Vec<_>>().join(", "))
}

/// O que o TMDB deixa em inglês mesmo em português, com os nomes que as fichas usam: o mesmo gênero
/// não pode aparecer duas vezes no filtro.
fn em_portugues(nome: String) -> String {
    match nome.as_str() {
        "Action & Adventure" => "Ação e aventura",
        "Sci-Fi & Fantasy" => "Ficção e fantasia",
        "War & Politics" => "Guerra e política",
        "Kids" => "Infantil",
        "News" => "Notícias",
        "Soap" => "Novela",
        "Talk" => "Talk show",
        "Thriller" => "Suspense",
        "TV Movie" => "Cinema TV",
        _ => return nome,
    }
    .into()
}

fn marcas(serie: bool, c: &Candidato) -> u8 {
    const ANIMACAO: u32 = 16;
    const DRAMA: u32 = 18;
    const FAMILIA: u32 = 10751;
    const KIDS: u32 = 10762;
    const SOAP: u32 = 10766;
    let tem = |id: u32| c.generos().any(|g| g == id);
    let lingua = c.original_language.as_str();
    let mut m = 0;
    if tem(ANIMACAO) && lingua == "ja" {
        m |= marca::ANIME;
    }
    if serie && tem(DRAMA) && !tem(ANIMACAO) && ["ko", "ja", "zh", "cn", "th"].contains(&lingua) {
        m |= marca::DORAMA;
    }
    if serie && tem(SOAP) {
        m |= marca::NOVELA;
    }
    if serie && tem(KIDS) || !serie && tem(FAMILIA) && tem(ANIMACAO) {
        m |= marca::INFANTIL;
    }
    m
}

/// Um título a perguntar.
pub struct Pedido {
    serie: bool,
    codigo: Option<u32>,
    nome: String,
    ano: u16,
}

pub fn pedidos(titulos: &[Titulo], fichas: &Fichas, detalhes: &Detalhes) -> Vec<Pedido> {
    let mut v: Vec<Pedido> = Vec::new();
    for t in titulos {
        let codigo = fichas.codigo(t.tipo, &t.nome);
        // As novelinhas não estão no TMDB, e a ficha delas vem na lista.
        if codigo.is_none() && t.marcas & marca::NOVELA != 0 {
            continue;
        }
        let ano = separar_ano(&t.nome).1.parse().or(t.ano.parse());
        v.push(Pedido {
            serie: t.tipo.eh_serie(),
            codigo,
            nome: t.nome.to_string(),
            ano: ano.unwrap_or_else(|_| detalhes.de(t.tipo, &t.nome).ano),
        });
    }
    // Os sem número costumam não ter ficha nenhuma: são os que mais ganham.
    v.sort_by_key(|p| p.codigo.is_some());
    v
}

/// Dividido entre a janela e quem busca.
#[derive(Default)]
pub struct Estado {
    pub filtros: Mutex<Filtros>,
    /// Um vídeo está tocando: a rede é dele.
    pub pausa: AtomicBool,
    /// Muda quando a busca em andamento deixa de servir.
    vez: AtomicU32,
}

impl Estado {
    pub fn parar(&self) -> u32 {
        self.vez.fetch_add(1, Relaxed) + 1
    }

    fn segue(&self, vez: u32) -> bool {
        while self.pausa.load(Relaxed) && self.vez.load(Relaxed) == vez {
            thread::sleep(Duration::from_secs(1));
        }
        self.vez.load(Relaxed) == vez
    }

    fn guardar(&self, hoje: u32) {
        let texto = {
            let mut f = trancar(&self.filtros);
            f.esquecer_antigos(hoje);
            serde_json::to_string(&*f)
        };
        if let Ok(t) = texto {
            dados::guardar_copia(ARQUIVO, &t);
        }
    }
}

/// O que ainda falta achar na leitura por ano.
#[derive(Default)]
struct Faltam {
    codigos: [HashSet<u32>; 2],
    /// Por nome sem acentos e ano; dois títulos da lista podem ser a mesma obra.
    nomes: [HashMap<(String, u16), Vec<String>>; 2],
}

impl Faltam {
    /// Anota o título se ele está na lista do usuário.
    fn achou(&mut self, serie: bool, c: &Candidato, f: &mut Filtros, hoje: u32) -> usize {
        let i = usize::from(serie);
        let mut n = usize::from(self.codigos[i].remove(&c.id));
        if let Some(ano) = c.ano().and_then(|a| a.try_into().ok()) {
            for nome in c.nomes() {
                for da_lista in self.nomes[i].remove(&(normalizar(nome), ano)).unwrap_or_default() {
                    f.nomear(serie, da_lista, c.id, hoje);
                    n += 1;
                }
            }
        }
        if n > 0 {
            f.anotar(serie, c, hoje);
        }
        n
    }
}

fn hoje() -> u32 {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (d.as_secs() / 86400) as u32
}

/// Uma falha de rede pode passar, e o TMDB pede calma com 429: espera um pouco antes de desistir.
fn insistir<T>(e: &Estado, vez: u32, pedir: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let mut espera = 2;
    loop {
        match pedir() {
            Err(x) if matches!(x.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied) || espera > 20 => {
                return Err(x);
            }
            Err(x) => {
                thread::sleep(Duration::from_secs(espera));
                espera *= 3;
                if !e.segue(vez) {
                    return Err(x);
                }
            }
            r => return r,
        }
    }
}

/// Reparte a fila entre poucas threads, sem passar do ritmo. Para no primeiro erro sem volta.
fn repartir<T: Send>(
    e: &Estado,
    vez: u32,
    fila: Vec<T>,
    fazer: impl Fn(T, &dyn Fn(Instant)) -> io::Result<()> + Sync,
) -> io::Result<()> {
    let (fila, erro) = (Mutex::new(VecDeque::from(fila)), Mutex::new(None));
    let ritmo = |comeco: Instant| thread::sleep(PASSO.saturating_sub(comeco.elapsed()));
    thread::scope(|s| {
        for _ in 0..LINHAS {
            s.spawn(|| {
                while e.segue(vez) && trancar(&erro).is_none() {
                    let Some(t) = ({ trancar(&fila).pop_front() }) else {
                        break;
                    };
                    if let Err(x) = fazer(t, &ritmo) {
                        *trancar(&erro) = Some(x);
                    }
                }
            });
        }
    });
    erro.into_inner().unwrap_or_else(|e| e.into_inner()).map_or(Ok(()), Err)
}

/// Demora: fora da thread da janela. Chama `avisar` quando há o que mostrar de novo. `vez` é o que
/// `parar` devolveu ao começar.
pub fn atualizar(
    e: &Estado,
    vez: u32,
    mut pedidos: Vec<Pedido>,
    chave: &str,
    avisar: &(dyn Fn() + Sync),
) -> io::Result<()> {
    let (hoje, chave) = (hoje(), chave.trim());
    if trancar(&e.filtros).vazio()
        && let Some(f) = dados::ler_copia(ARQUIVO).and_then(|t| serde_json::from_str::<Filtros>(&t).ok())
    {
        dados::usar_copia(ARQUIVO);
        *trancar(&e.filtros) = f;
        avisar();
    }
    // Sem os gêneros não há filtro. É também onde uma chave errada aparece.
    for tipo in ["movie", "tv"] {
        let g = insistir(e, vez, || notas::generos(tipo, chave))?;
        trancar(&e.filtros).conhecer(g);
    }
    {
        let f = trancar(&e.filtros);
        pedidos.retain(|p| !f.em_dia(p.serie, p.codigo, &p.nome, hoje));
    }
    if pedidos.is_empty() {
        return Ok(());
    }
    let r = buscar(e, vez, pedidos, chave, hoje, avisar);
    // Mesmo pela metade, o que chegou vale.
    e.guardar(hoje);
    avisar();
    r
}

fn buscar(
    e: &Estado,
    vez: u32,
    pedidos: Vec<Pedido>,
    chave: &str,
    hoje: u32,
    avisar: &(dyn Fn() + Sync),
) -> io::Result<()> {
    let mut faltam = Faltam::default();
    let mut por_ano: HashMap<(bool, u16), usize> = HashMap::new();
    for p in &pedidos {
        let i = usize::from(p.serie);
        let novo = match p.codigo {
            Some(c) => faltam.codigos[i].insert(c),
            None if p.ano > 0 => {
                let nome = normalizar(separar_numero(separar_ano(&p.nome).0).0);
                faltam.nomes[i].entry((nome, p.ano)).or_default().push(p.nome.clone());
                true
            }
            None => false,
        };
        if novo && p.ano > 0 {
            *por_ano.entry((p.serie, p.ano)).or_default() += 1;
        }
    }
    // Os anos com mais títulos primeiro.
    let mut anos: Vec<_> = por_ano.into_iter().filter(|a| a.1 >= COMPENSA).collect();
    anos.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));
    let faltam = Mutex::new(faltam);
    // O preenchimento leva minutos, e o programa pode ser fechado no meio.
    let ultima = Mutex::new(Instant::now());
    let mostrar = || {
        let mut u = trancar(&ultima);
        if u.elapsed() > MOSTRAR {
            *u = Instant::now();
            drop(u);
            e.guardar(hoje);
            avisar();
        }
    };
    if !anos.is_empty() {
        repartir(e, vez, anos, |((serie, ano), mut resta), ritmo| {
            let mut ultimas = VecDeque::from([1; PACIENCIA]);
            for pagina in 1..=ULTIMA {
                if !e.segue(vez) {
                    break;
                }
                let comeco = Instant::now();
                let r: Busca = match insistir(e, vez, || notas::do_ano(serie, ano, pagina, chave)) {
                    Err(x) if x.kind() == ErrorKind::NotFound => break,
                    r => r?,
                };
                let ganho: usize = {
                    let (mut p, mut f) = (trancar(&faltam), trancar(&e.filtros));
                    r.results.iter().map(|c| p.achou(serie, c, &mut f, hoje)).sum()
                };
                resta = resta.saturating_sub(ganho);
                ultimas.pop_front();
                ultimas.push_back(ganho);
                // Uma página custa o mesmo que perguntar por um título só.
                if resta == 0 || pagina >= r.total_pages || ultimas.iter().sum::<usize>() < PACIENCIA {
                    break;
                }
                mostrar();
                ritmo(comeco);
            }
            Ok(())
        })?;
    }

    let mut vistos = HashSet::new();
    let sobra: Vec<Pedido> = {
        let f = trancar(&e.filtros);
        let falta = |p: &Pedido| !f.em_dia(p.serie, p.codigo, &p.nome, hoje);
        let mut novo = |p: &Pedido| p.codigo.is_none_or(|c| vistos.insert((p.serie, c)));
        pedidos.into_iter().filter(|p| falta(p) && novo(p)).collect()
    };
    repartir(e, vez, sobra, |p, ritmo| {
        let comeco = Instant::now();
        let achado = insistir(e, vez, || match p.codigo {
            Some(c) => notas::titulo(p.serie, c, chave).map(Some),
            None => notas::achar(
                &Procurado {
                    codigo: None,
                    nome: p.nome.clone(),
                    ano: if p.ano > 0 { p.ano.to_string() } else { String::new() },
                    serie: p.serie,
                },
                chave,
            ),
        });
        let achado = match achado {
            // O TMDB apagou o título. Um registro vazio evita perguntar de novo tão cedo.
            Err(x) if x.kind() == ErrorKind::NotFound => None,
            r => r?,
        };
        {
            let mut f = trancar(&e.filtros);
            if let Some(c) = &achado {
                f.anotar(p.serie, c, hoje);
            }
            match p.codigo {
                None => f.nomear(p.serie, p.nome, achado.map_or(0, |c| c.id), hoje),
                Some(c) if achado.is_none() => {
                    f.titulos[usize::from(p.serie)].insert(c, Registro(0, 0, 0, 0, 0, hoje));
                }
                Some(_) => {}
            }
        }
        mostrar();
        ritmo(comeco);
        Ok(())
    })
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::formato::acervo::TipoTitulo;

    fn candidato(t: &str) -> Candidato {
        serde_json::from_str(t).unwrap()
    }

    fn filtros() -> Filtros {
        let mut f = Filtros::default();
        f.conhecer(vec![
            (18, "Drama".into()),
            (27, "Terror".into()),
            (53, "Thriller".into()),
            (10765, "Sci-Fi & Fantasy".into()),
            (10770, "Cinema TV".into()),
        ]);
        f
    }

    #[test]
    fn o_tmdb_vale_mais_que_a_lista() {
        let fichas =
            Fichas::ler("f\tCasa\t7\t\tDrama\t\nf\tVila\t8\t\tSuspense,TV,Lobo Alfa\t\nf\tRua\t9\t\tDrama\t\n".into());
        let detalhes = Detalhes::ler("f\tCasa\t2001\t5.0\tL\t3\tBR\nf\tRua\t1999\t6.1\tL\t2\tBR\n", "");
        let t = |n: &str| Titulo::de_teste(n, TipoTitulo::Filme);
        let mut f = filtros();
        // Enquanto nada chegou, os filtros são os da lista.
        assert_eq!(
            ver(Some(&f), &fichas, &detalhes, &t("Vila")).1,
            "Suspense, TV, Lobo Alfa"
        );
        assert_eq!(ver(None, &fichas, &detalhes, &t("Casa")).0.nota, 50);

        let c = r#"{"id":7,"genre_ids":[27,10765,99999],"vote_average":7.26,"vote_count":900,
            "release_date":"2003-05-01","popularity":12.4,"original_language":"pt"}"#;
        f.anotar(false, &candidato(c), 100);
        let (v, g) = ver(Some(&f), &fichas, &detalhes, &t("Casa"));
        assert_eq!((v.ano, v.nota, v.popular), (2003, 73, 12));
        assert_eq!(g, "Terror, Ficção e fantasia");
        // Sem resposta do TMDB, da lista só entram os gêneros que ele conhece.
        assert_eq!(ver(Some(&f), &fichas, &detalhes, &t("Vila")).1, "Suspense, Cinema TV");
        // O que falta lá, a lista completa; nota de poucos votos não conta.
        f.anotar(false, &candidato(r#"{"id":9,"vote_average":10.0,"vote_count":1}"#), 100);
        let (v, g) = ver(Some(&f), &fichas, &detalhes, &t("Rua"));
        assert_eq!((v.ano, v.nota, g.as_str()), (1999, 61, "Drama"));
    }

    #[test]
    fn categorias_pelo_tmdb() {
        let m = |serie, t| marcas(serie, &candidato(t));
        let anime = r#"{"genre_ids":[16,10765],"original_language":"ja"}"#;
        assert_eq!((m(true, anime), m(false, anime)), (marca::ANIME, marca::ANIME));
        let coreano = r#"{"genre_ids":[18],"original_language":"ko"}"#;
        assert_eq!((m(true, coreano), m(false, coreano)), (marca::DORAMA, 0));
        // A página de um título só traz os gêneros com nome.
        assert_eq!(
            m(
                true,
                r#"{"genres":[{"id":10766,"name":"Soap"}],"original_language":"pt"}"#
            ),
            marca::NOVELA
        );
        assert_eq!(m(false, r#"{"genre_ids":[16,10751]}"#), marca::INFANTIL);
        assert_eq!(m(false, r#"{"genre_ids":[10751]}"#), 0);
    }

    #[test]
    fn acha_por_numero_e_por_nome_com_ano() {
        let mut f = filtros();
        let mut p = Faltam::default();
        p.codigos[0].insert(7);
        p.nomes[0].insert(("agua viva".into(), 2010), vec!["Água Viva (2010)".into()]);
        let c = |id: u32, nome: &str, ano: u16| {
            candidato(&format!(
                r#"{{"id":{id},"title":"{nome}","release_date":"{ano}-01-01","genre_ids":[18]}}"#
            ))
        };
        assert_eq!(p.achou(false, &c(5, "Outro", 2010), &mut f, 1), 0);
        assert_eq!(p.achou(false, &c(6, "Água Viva", 1990), &mut f, 1), 0);
        assert_eq!(p.achou(false, &c(7, "Sete", 2010), &mut f, 1), 1);
        assert_eq!(p.achou(false, &c(8, "Água viva", 2010), &mut f, 1), 1);
        let t = Titulo::de_teste("Água Viva (2010)", TipoTitulo::Filme);
        let (v, g) = ver(Some(&f), &Fichas::default(), &Detalhes::default(), &t);
        assert_eq!((v.ano, g.as_str()), (2010, "Drama"));
    }

    #[test]
    fn so_pergunta_o_que_venceu() {
        let mut f = filtros();
        f.anotar(false, &candidato(r#"{"id":7}"#), 100);
        f.nomear(false, "Sete".into(), 7, 100);
        f.nomear(false, "Nada".into(), 0, 100);
        // O que vai para o arquivo volta igual.
        let mut f: Filtros = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        for (codigo, nome) in [(Some(7), "x"), (None, "Sete"), (None, "Nada")] {
            assert!(f.em_dia(false, codigo, nome, 100 + VENCE - 1), "{nome}");
            assert!(!f.em_dia(false, codigo, nome, 100 + VENCE), "{nome}");
        }
        assert!(!f.em_dia(true, Some(7), "x", 100) && !f.em_dia(false, None, "Novo", 100));
        f.esquecer_antigos(100 + ESQUECE);
        assert!(f.vazio() && f.nomes[0].is_empty() && !f.generos.is_empty());
    }
}
