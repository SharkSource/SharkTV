//! Nota do IMDb, página do título lá e sinopse em português.
//!
//! A nota vem do arquivo diário que o IMDb oferece para uso pessoal, guardado no computador; o
//! número do IMDb vem do Wikidata. Nenhum dos dois pede chave. A sinopse vem do TMDB, com a chave
//! gratuita do próprio usuário.

use crate::dados;
use crate::formato::normalizar;
use crate::rede::{self, falha};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

const ARQUIVO: &str = "https://datasets.imdbws.com/title.ratings.tsv.gz";
/// As notas mudam pouco: uma vez por semana basta.
const VALIDADE: Duration = Duration::from_secs(7 * 24 * 3600);
/// Número do título, nota vezes 10 e votos.
const REGISTRO: usize = 9;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// Código como `tt0111161`.
    pub imdb: Option<String>,
    /// Nota vezes 10 e votos.
    pub nota: Option<(u8, u32)>,
    pub sinopse: Option<String>,
    /// Do TMDB, para o título que veio sem ficha na lista.
    pub generos: String,
    pub ano: String,
    /// Nota do TMDB vezes 10; 0 quando não há.
    pub nota_tmdb: u8,
    /// Por que não há sinopse, para dizer na página.
    pub falta: Option<Falta>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Falta {
    ChaveRecusada,
    NaoAchou,
    SemResposta,
}

/// O título como está na lista.
pub struct Procurado {
    /// Número no TMDB, quando a lista o traz.
    pub codigo: Option<u32>,
    pub nome: String,
    pub ano: String,
    pub serie: bool,
}

/// Demora: fora da thread da janela. Chama `avisar` com a sinopse assim que ela chega e de novo
/// com a nota do IMDb, que na primeira vez depende de um arquivo grande.
pub fn buscar(p: &Procurado, chave: &str, avisar: impl Fn(Info)) {
    let (mut info, chave) = (Info::default(), chave.trim());
    let mut codigo = p.codigo;
    if !chave.is_empty() {
        let achado = match codigo {
            Some(c) => Ok(Some(c)),
            None => pelo_nome(p, chave),
        };
        codigo = *achado.as_ref().unwrap_or(&None);
        match achado.and_then(|c| c.map(|c| tmdb(c, p.serie, chave)).transpose()) {
            Ok(Some(r)) => {
                info.sinopse = Some(r.overview).filter(|s| !s.trim().is_empty());
                info.falta = info.sinopse.is_none().then_some(Falta::NaoAchou);
                info.imdb = r.external_ids.imdb_id.filter(|i| eh_codigo(i));
                info.generos = r.genres.into_iter().map(|g| g.name).collect::<Vec<_>>().join(", ");
                let data = if p.serie { r.first_air_date } else { r.release_date };
                info.ano = data.get(..4).unwrap_or_default().into();
                info.nota_tmdb = (r.vote_average * 10.0).round() as u8;
            }
            Ok(None) => info.falta = Some(Falta::NaoAchou),
            Err(e) => {
                info.falta = Some(match e.kind() {
                    io::ErrorKind::PermissionDenied => Falta::ChaveRecusada,
                    io::ErrorKind::NotFound => Falta::NaoAchou,
                    _ => Falta::SemResposta,
                });
            }
        }
        avisar(info.clone());
    }
    if info.imdb.is_none() {
        info.imdb = codigo.and_then(|c| wikidata(c, p.serie));
    }
    info.nota = info.imdb.as_deref().and_then(nota);
    avisar(info);
}

fn eh_codigo(t: &str) -> bool {
    t.strip_prefix("tt")
        .is_some_and(|n| n.len() >= 7 && n.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Tmdb {
    overview: String,
    external_ids: Codigos,
    genres: Vec<Genero>,
    release_date: String,
    first_air_date: String,
    vote_average: f32,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Codigos {
    imdb_id: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Genero {
    name: String,
}

fn pedir(caminho: &str, chave: &str) -> io::Result<String> {
    let url = format!("https://api.themoviedb.org/3/{caminho}");
    // A chave longa (v4) vai no cabeçalho; a curta (v3), no endereço.
    if chave.len() > 40 {
        rede::texto_com(&url, &[("Authorization", &format!("Bearer {chave}"))])
    } else {
        rede::texto_com(&format!("{url}&api_key={chave}"), &[])
    }
}

fn tmdb(codigo: u32, serie: bool, chave: &str) -> io::Result<Tmdb> {
    let tipo = if serie { "tv" } else { "movie" };
    let guardado = format!("tmdb2:{tipo}:{codigo}");
    if let Some(t) = dados::ler_copia(&guardado) {
        return serde_json::from_str(&t).map_err(falha);
    }
    let em = |lingua: &str| -> io::Result<Tmdb> {
        let t = pedir(
            &format!("{tipo}/{codigo}?language={lingua}&append_to_response=external_ids"),
            chave,
        )?;
        serde_json::from_str(&t).map_err(falha)
    };
    let mut r = em("pt-BR")?;
    if r.overview.trim().is_empty() {
        r.overview = em("en-US")?.overview;
    }
    dados::guardar_copia(&guardado, &serde_json::to_string(&r)?);
    Ok(r)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Busca {
    results: Vec<Candidato>,
}

/// Filmes trazem `title`; séries, `name`.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Candidato {
    id: u32,
    title: String,
    name: String,
    original_title: String,
    original_name: String,
    release_date: String,
    first_air_date: String,
    vote_count: u32,
}

impl Candidato {
    /// Nome igual em português ou no original.
    fn se_chama(&self, nome: &str) -> bool {
        let nome = normalizar(nome);
        !nome.is_empty()
            && [&self.title, &self.name, &self.original_title, &self.original_name]
                .iter()
                .any(|t| normalizar(t) == nome)
    }

    fn ano(&self) -> Option<i32> {
        let d = if self.release_date.is_empty() {
            &self.first_air_date
        } else {
            &self.release_date
        };
        d.get(..4)?.parse().ok()
    }
}

/// Procura no TMDB o título que a lista trouxe sem número.
fn pelo_nome(p: &Procurado, chave: &str) -> io::Result<Option<u32>> {
    let (nome, ano) = separar_ano(&p.nome);
    let (nome, numero) = separar_numero(nome);
    let ano = if ano.is_empty() { p.ano.as_str() } else { ano };
    let tipo = if p.serie { "tv" } else { "movie" };
    let guardado = format!("tmdb-nome:{tipo}:{}", p.nome);
    if let Some(c) = dados::ler_copia(&guardado).and_then(|t| t.parse().ok()) {
        return Ok(Some(c));
    }
    let achar = || -> io::Result<Option<u32>> {
        if let Some(n) = numero
            && let Ok(t) = pedir(&format!("{tipo}/{n}?language=pt-BR"), chave)
            && serde_json::from_str::<Candidato>(&t).is_ok_and(|c| c.se_chama(nome))
        {
            return Ok(Some(n));
        }
        let buscar = |t: &str| -> io::Result<Vec<Candidato>> {
            let busca = format!("search/{tipo}?language=pt-BR&query={}", codificar(t));
            let r: Busca = serde_json::from_str(&pedir(&busca, chave)?).map_err(falha)?;
            Ok(r.results)
        };
        if let Some(c) = escolher(&buscar(nome)?, &[nome], ano) {
            return Ok(Some(c));
        }
        // "Título em português - Título original" é comum nas listas; os dois têm de bater.
        match nome.split_once(" - ") {
            Some((a, b)) => Ok(escolher(&buscar(b)?, &[a, b], ano)),
            None => Ok(None),
        }
    };
    let achado = achar()?;
    if let Some(c) = achado {
        dados::guardar_copia(&guardado, &c.to_string());
    }
    Ok(achado)
}

/// Só aceita nome igual e ano próximo: a lista pode trazer o da estreia no Brasil. Sem o ano, nomes
/// repetidos ficam sem sinopse: melhor do que mostrar a de outro filme.
fn escolher(achados: &[Candidato], nomes: &[&str], ano: &str) -> Option<u32> {
    let mut iguais = achados.iter().filter(|c| nomes.iter().all(|n| c.se_chama(n)));
    if let Ok(ano) = ano.parse::<i32>() {
        return iguais
            .filter(|c| c.ano().is_some_and(|a| (a - ano).abs() <= 2))
            .max_by_key(|c| c.vote_count)
            .map(|c| c.id);
    }
    let c = iguais.next()?;
    iguais.next().is_none().then_some(c.id)
}

/// Algumas listas põem o número do TMDB no fim: "Irmãos [542491]". E o idioma: "Irmãos Legendado".
fn separar_numero(nome: &str) -> (&str, Option<u32>) {
    let (nome, numero) = match nome.strip_suffix(']').and_then(|r| r.rsplit_once('[')) {
        Some((antes, n)) if !antes.trim().is_empty() && n.parse::<u32>().is_ok() => (antes.trim(), n.parse().ok()),
        _ => (nome, None),
    };
    let nome = [" Legendado", " Dublado"]
        .iter()
        .find_map(|f| nome.strip_suffix(f))
        .unwrap_or(nome);
    (nome.trim(), numero)
}

/// Tira os anos do fim: "Logan Lucky (2017) (2017)" vira "Logan Lucky" e "2017".
fn separar_ano(nome: &str) -> (&str, &str) {
    let (mut resto, mut ano) = (nome.trim(), "");
    while let Some((antes, a)) = resto.strip_suffix(')').and_then(|r| r.rsplit_once('('))
        && a.len() == 4
        && a.bytes().all(|b| b.is_ascii_digit())
        && !antes.trim().is_empty()
    {
        (resto, ano) = (antes.trim(), a);
    }
    (resto, ano)
}

/// Texto para dentro de um endereço.
pub fn codificar(t: &str) -> String {
    t.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// O Wikidata liga o número do TMDB ao do IMDb.
fn wikidata(codigo: u32, serie: bool) -> Option<String> {
    let propriedade = if serie { "P4983" } else { "P4947" };
    let guardado = format!("wikidata:{propriedade}:{codigo}");
    if let Some(t) = dados::ler_copia(&guardado) {
        return Some(t).filter(|t| eh_codigo(t));
    }
    let url = format!(
        "https://query.wikidata.org/sparql?query=SELECT%20%3Fi%20WHERE%20%7B%20%3Ff%20wdt%3A{propriedade}%20%22{codigo}%22%3B%20wdt%3AP345%20%3Fi%20%7D"
    );
    let t = rede::texto_com(&url, &[("Accept", "text/csv")]).ok()?;
    let achado = t.lines().map(str::trim).find(|l| eh_codigo(l))?;
    dados::guardar_copia(&guardado, achado);
    Some(achado.to_string())
}

static BAIXANDO: Mutex<()> = Mutex::new(());

fn caminho() -> PathBuf {
    dados::pasta().join("imdb.bin")
}

fn nota(imdb: &str) -> Option<(u8, u32)> {
    let id: u32 = imdb.strip_prefix("tt")?.parse().ok()?;
    let arquivo = caminho();
    {
        let _um_por_vez = BAIXANDO.lock().unwrap_or_else(|e| e.into_inner());
        let vence = fs::metadata(&arquivo)
            .and_then(|m| m.modified())
            .is_ok_and(|m| m.elapsed().is_ok_and(|e| e < VALIDADE));
        if !vence {
            // Sem rede, as notas antigas ainda servem.
            _ = baixar(&arquivo);
        }
    }
    procurar(&mut File::open(arquivo).ok()?, id).ok().flatten()
}

fn baixar(destino: &PathBuf) -> io::Result<()> {
    let r = rede::abrir(&crate::formato::Fonte::nova(ARQUIVO), None)?;
    let notas = ler(BufReader::with_capacity(
        256 * 1024,
        flate2::read::GzDecoder::new(r.corpo),
    ))?;
    if notas.len() < 1000 {
        return Err(falha("arquivo de notas incompleto"));
    }
    if let Some(p) = destino.parent() {
        fs::create_dir_all(p)?;
    }
    let provisorio = destino.with_extension("novo");
    let mut f = io::BufWriter::new(File::create(&provisorio)?);
    for (id, nota, votos) in notas {
        f.write_all(&id.to_le_bytes())?;
        f.write_all(&[nota])?;
        f.write_all(&votos.to_le_bytes())?;
    }
    f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    fs::rename(provisorio, destino)
}

/// Em ordem de número, para procurar sem carregar o arquivo.
fn ler(mut r: impl BufRead) -> io::Result<Vec<(u32, u8, u32)>> {
    let mut v = Vec::with_capacity(1_800_000);
    let mut linha = String::new();
    while r.read_line(&mut linha)? > 0 {
        let mut p = linha.trim_end().split('\t');
        if let (Some(Ok(id)), Some(Ok(nota)), Some(Ok(votos))) = (
            p.next().and_then(|i| i.strip_prefix("tt")).map(str::parse::<u32>),
            p.next().map(str::parse::<f32>),
            p.next().map(str::parse::<u32>),
        ) {
            v.push((id, (nota * 10.0).round() as u8, votos));
        }
        linha.clear();
    }
    v.sort_unstable();
    Ok(v)
}

fn procurar(f: &mut (impl Read + Seek), id: u32) -> io::Result<Option<(u8, u32)>> {
    let total = f.seek(SeekFrom::End(0))? / REGISTRO as u64;
    let (mut de, mut ate) = (0, total);
    let mut b = [0; REGISTRO];
    while de < ate {
        let meio = (de + ate) / 2;
        f.seek(SeekFrom::Start(meio * REGISTRO as u64))?;
        f.read_exact(&mut b)?;
        let achado = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if achado == id {
            return Ok(Some((b[4], u32::from_le_bytes([b[5], b[6], b[7], b[8]]))));
        }
        if achado < id { de = meio + 1 } else { ate = meio }
    }
    Ok(None)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nota_por_busca_no_arquivo() {
        let t = "tconst\taverageRating\tnumVotes\ntt10000000\t7.1\t50\ntt0000001\t5.7\t2100\ntt0111161\t9.3\t3000000\n";
        let v = ler(t.as_bytes()).unwrap();
        assert_eq!(v.iter().map(|x| x.0).collect::<Vec<_>>(), [1, 111_161, 10_000_000]);
        let mut b = Vec::new();
        for (id, n, q) in v {
            b.extend(id.to_le_bytes());
            b.push(n);
            b.extend(q.to_le_bytes());
        }
        let mut f = io::Cursor::new(b);
        assert_eq!(procurar(&mut f, 111_161).unwrap(), Some((93, 3_000_000)));
        assert_eq!(procurar(&mut f, 10_000_000).unwrap(), Some((71, 50)));
        assert_eq!(procurar(&mut f, 7).unwrap(), None);
        assert!(eh_codigo("tt0111161") && !eh_codigo("nm0111161") && !eh_codigo("tt1/../x"));
    }

    #[test]
    fn separa_o_ano_do_nome() {
        assert_eq!(separar_ano("Logan Lucky (2017)"), ("Logan Lucky", "2017"));
        assert_eq!(separar_ano("007: Sem Tempo (2021) (2021)"), ("007: Sem Tempo", "2021"));
        assert_eq!(separar_ano("1917"), ("1917", ""));
        assert_eq!(separar_ano("(2012)"), ("(2012)", ""));
        assert_eq!(separar_ano("Nome (Legendado)"), ("Nome (Legendado)", ""));
    }

    #[test]
    fn so_escolhe_o_titulo_certo() {
        let c = |id, title: &str, original: &str, data: &str, vote_count| Candidato {
            id,
            title: title.into(),
            original_title: original.into(),
            release_date: data.into(),
            vote_count,
            ..Candidato::default()
        };
        let v = [
            c(1, "Tangled Up", "", "2010-01-01", 5),
            c(2, "Tangled", "", "2001-05-01", 9),
            c(3, "TANGLED!", "", "2010-11-24", 900),
            c(4, "Tangled", "", "2012-01-01", 1),
            c(5, "Menina da Janela", "Camdaki Kız", "2021-01-01", 7),
        ];
        assert_eq!(escolher(&v, &["Tangled"], "2010"), Some(3));
        assert_eq!(escolher(&v, &["Tangled"], "2012"), Some(3)); // o conhecido, com o ano trocado
        assert_eq!(escolher(&v, &["Tangled"], "2002"), Some(2));
        assert_eq!(escolher(&v, &["Tangled"], "1990"), None);
        assert_eq!(escolher(&v, &["Tangled"], ""), None);
        assert_eq!(escolher(&v, &["Tangled up"], ""), Some(1));
        assert_eq!(escolher(&v, &["???"], ""), None);
        assert_eq!(escolher(&v, &["Menina da Janela", "Camdaki Kız"], ""), Some(5));
        assert_eq!(escolher(&v, &["Tangled Up", "Part. Fulano"], ""), None);
    }

    #[test]
    fn separa_o_numero_e_o_idioma() {
        assert_eq!(separar_numero("Irmãos [542491]"), ("Irmãos", Some(542_491)));
        assert_eq!(separar_numero("Hustlers Legendado"), ("Hustlers", None));
        assert_eq!(separar_numero("[REC]"), ("[REC]", None));
        assert_eq!(separar_numero("Filme [HD]"), ("Filme [HD]", None));
    }
}
