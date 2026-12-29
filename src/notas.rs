//! Nota do IMDb, página do título lá e sinopse em português.
//!
//! A nota vem do arquivo diário que o IMDb oferece para uso pessoal, guardado no computador; o
//! número do IMDb vem do Wikidata. Nenhum dos dois pede chave. A sinopse vem do TMDB, com a chave
//! gratuita do próprio usuário.

use crate::dados;
use crate::formato::normalizar;
use crate::rede::{self, falha};
use crate::trancar;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

const ARQUIVO: &str = "https://datasets.imdbws.com/title.ratings.tsv.gz";
/// As notas mudam pouco: uma vez por semana basta.
const VALIDADE: Duration = Duration::from_secs(7 * 24 * 3600);
/// Recomendações e elenco mudam devagar.
const VALIDADE_TMDB: Duration = Duration::from_secs(30 * 24 * 3600);
const MAXIMO_ELENCO: usize = 24;
/// Número do título, nota vezes 10 e votos.
const REGISTRO: usize = 9;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// Número no TMDB, da lista ou achado pelo nome.
    pub codigo: Option<u32>,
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
    /// Em minutos; 0 quando não se sabe.
    pub duracao: u16,
    /// Quem dirigiu o filme ou criou a série.
    pub autoria: String,
    pub elenco: Vec<Pessoa>,
    /// Nome da coleção e as obras dela, por data.
    pub colecao: Option<(String, Vec<Obra>)>,
    pub recomendados: Vec<Obra>,
    /// Por que não há sinopse, para dizer na página.
    pub falta: Option<Falta>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Falta {
    ChaveRecusada,
    NaoAchou,
    SemResposta,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pessoa {
    pub codigo: u32,
    pub nome: String,
    pub papel: String,
    pub foto: Option<String>,
}

/// Filme ou série do TMDB, para procurar na lista.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Obra {
    pub codigo: u32,
    /// Em português e o original.
    pub nomes: [String; 2],
    pub ano: Option<i32>,
    pub serie: bool,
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
                info.codigo = codigo;
                info.sinopse = Some(r.overview).filter(|s| !s.trim().is_empty());
                info.falta = info.sinopse.is_none().then_some(Falta::NaoAchou);
                info.imdb = r.external_ids.imdb_id.filter(|i| eh_codigo(i));
                info.generos = r.genres.into_iter().map(|g| g.name).collect::<Vec<_>>().join(", ");
                let data = if p.serie { r.first_air_date } else { r.release_date };
                info.ano = data.get(..4).unwrap_or_default().into();
                info.nota_tmdb = (r.vote_average * 10.0).round() as u8;
                info.duracao = r.runtime;
                info.autoria = r.autoria.join(", ");
                info.elenco = r.elenco.into_iter().map(Ator::pessoa).collect();
                info.recomendados = r.recomendados.into_iter().map(|c| c.obra(p.serie)).collect();
                // Sem a coleção, o resto da página ainda vale.
                info.colecao = r.belongs_to_collection.and_then(|c| colecao(c.id, chave).ok());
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

/// Filmes e séries em que a pessoa atuou ou que dirigiu, dos mais para os menos conhecidos.
pub fn obras_de(pessoa: u32, chave: &str) -> io::Result<Vec<Obra>> {
    let r: Carreira = consultar(
        &format!("person/{pessoa}/combined_credits?language=pt-BR"),
        chave.trim(),
    )?;
    let mut v = r.cast;
    v.extend(r.crew.into_iter().filter(|c| c.job == "Director"));
    v.sort_by_key(|c| std::cmp::Reverse(c.vote_count));
    Ok(v.into_iter()
        .map(|c| {
            let serie = c.media_type == "tv";
            c.obra(serie)
        })
        .collect())
}

/// Nome e resumo de um episódio.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Sobre {
    #[serde(rename = "episode_number")]
    pub numero: u16,
    #[serde(rename = "name", deserialize_with = "ou_vazio")]
    pub nome: String,
    #[serde(rename = "overview", deserialize_with = "ou_vazio")]
    pub resumo: String,
    /// Em minutos; 0 quando não se sabe.
    #[serde(rename = "runtime", deserialize_with = "ou_vazio")]
    pub duracao: u16,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Temporada {
    #[serde(deserialize_with = "ou_vazio")]
    episodes: Vec<Sobre>,
}

/// Os episódios de uma temporada, em português.
pub fn temporada(serie: u32, numero: u16, chave: &str) -> io::Result<Vec<Sobre>> {
    let r: Temporada = consultar(&format!("tv/{serie}/season/{numero}?language=pt-BR"), chave.trim())?;
    Ok(r.episodes)
}

/// Os títulos que o TMDB recomenda a quem viu este.
pub fn recomendados(p: &Procurado, chave: &str) -> io::Result<Vec<Obra>> {
    let chave = chave.trim();
    let codigo = match p.codigo {
        Some(c) => Some(c),
        None => pelo_nome(p, chave)?,
    };
    let Some(c) = codigo else { return Ok(Vec::new()) };
    let r = tmdb(c, p.serie, chave)?;
    Ok(r.recomendados.into_iter().map(|c| c.obra(p.serie)).collect())
}

fn colecao(codigo: u32, chave: &str) -> io::Result<(String, Vec<Obra>)> {
    let mut r: Colecao = consultar(&format!("collection/{codigo}?language=pt-BR"), chave)?;
    // As que ainda não têm data vão para o fim.
    r.parts.sort_by(|a, b| {
        (a.release_date.is_empty(), &a.release_date).cmp(&(b.release_date.is_empty(), &b.release_date))
    });
    // "Superman: Coleção" é como o TMDB escreve.
    let nome = match r.name.strip_suffix(": Coleção").or(r.name.strip_suffix(" - Coleção")) {
        Some(n) => format!("Coleção {n}"),
        None => r.name,
    };
    Ok((nome, r.parts.into_iter().map(|c| c.obra(false)).collect()))
}

/// Resposta do TMDB só com o que o app usa, guardada por um tempo; sem rede, vale a antiga.
fn consultar<T: Default + Serialize + DeserializeOwned>(caminho: &str, chave: &str) -> io::Result<T> {
    let guardado = format!("tmdb:{caminho}");
    let ler = |t: String| serde_json::from_str(&t).map_err(falha);
    if let Some(r) = dados::ler_copia_nova(&guardado, VALIDADE_TMDB).and_then(|t| ler(t).ok()) {
        return Ok(r);
    }
    match pedir(caminho, chave) {
        Ok(t) => {
            let r: T = ler(t)?;
            dados::guardar_copia(&guardado, &serde_json::to_string(&r)?);
            Ok(r)
        }
        Err(e) => dados::ler_copia(&guardado).ok_or(e).and_then(ler),
    }
}

/// O TMDB manda `null` onde falta a informação.
fn ou_vazio<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

fn eh_codigo(t: &str) -> bool {
    t.strip_prefix("tt")
        .is_some_and(|n| n.len() >= 7 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// O que fica guardado de cada título.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Tmdb {
    overview: String,
    external_ids: Codigos,
    genres: Vec<Nome>,
    release_date: String,
    first_air_date: String,
    vote_average: f32,
    runtime: u16,
    belongs_to_collection: Option<DaColecao>,
    autoria: Vec<String>,
    elenco: Vec<Ator>,
    recomendados: Vec<Candidato>,
}

/// A resposta do TMDB para um título.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Completo {
    #[serde(deserialize_with = "ou_vazio")]
    overview: String,
    #[serde(deserialize_with = "ou_vazio")]
    external_ids: Codigos,
    #[serde(deserialize_with = "ou_vazio")]
    genres: Vec<Nome>,
    #[serde(deserialize_with = "ou_vazio")]
    release_date: String,
    #[serde(deserialize_with = "ou_vazio")]
    first_air_date: String,
    #[serde(deserialize_with = "ou_vazio")]
    vote_average: f32,
    #[serde(deserialize_with = "ou_vazio")]
    runtime: u16,
    belongs_to_collection: Option<DaColecao>,
    #[serde(deserialize_with = "ou_vazio")]
    created_by: Vec<Nome>,
    /// Nas séries, `aggregate_credits`: o elenco de todas as temporadas.
    #[serde(alias = "aggregate_credits", deserialize_with = "ou_vazio")]
    credits: Creditos,
    #[serde(deserialize_with = "ou_vazio")]
    recommendations: Busca,
}

impl From<Completo> for Tmdb {
    fn from(mut c: Completo) -> Self {
        c.credits.cast.truncate(MAXIMO_ELENCO);
        let mut autoria: Vec<String> = if c.created_by.is_empty() {
            let direcao = c.credits.crew.into_iter().filter(|p| p.job == "Director");
            direcao.map(|p| p.name).collect()
        } else {
            c.created_by.into_iter().map(|p| p.name).collect()
        };
        autoria.truncate(2);
        Self {
            overview: c.overview,
            external_ids: c.external_ids,
            genres: c.genres,
            release_date: c.release_date,
            first_air_date: c.first_air_date,
            vote_average: c.vote_average,
            runtime: c.runtime,
            belongs_to_collection: c.belongs_to_collection,
            autoria,
            elenco: c.credits.cast,
            recomendados: c.recommendations.results,
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Codigos {
    imdb_id: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Nome {
    #[serde(deserialize_with = "ou_vazio")]
    name: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct DaColecao {
    id: u32,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Colecao {
    #[serde(deserialize_with = "ou_vazio")]
    name: String,
    #[serde(deserialize_with = "ou_vazio")]
    parts: Vec<Candidato>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Carreira {
    #[serde(deserialize_with = "ou_vazio")]
    cast: Vec<Candidato>,
    #[serde(deserialize_with = "ou_vazio")]
    crew: Vec<Candidato>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Creditos {
    cast: Vec<Ator>,
    crew: Vec<Equipe>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Equipe {
    #[serde(deserialize_with = "ou_vazio")]
    name: String,
    #[serde(deserialize_with = "ou_vazio")]
    job: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Ator {
    id: u32,
    #[serde(deserialize_with = "ou_vazio")]
    name: String,
    #[serde(deserialize_with = "ou_vazio")]
    character: String,
    profile_path: Option<String>,
    /// Nas séries, o personagem vem aqui.
    roles: Vec<Papel>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Papel {
    #[serde(deserialize_with = "ou_vazio")]
    character: String,
}

impl Ator {
    fn pessoa(self) -> Pessoa {
        let papel = Some(self.character)
            .filter(|c| !c.is_empty())
            .or_else(|| self.roles.into_iter().map(|r| r.character).find(|c| !c.is_empty()))
            .unwrap_or_default();
        Pessoa {
            codigo: self.id,
            nome: self.name,
            // "Voz" é o que o TMDB acrescenta nas animações.
            papel: papel.replace("(voice)", "(voz)"),
            foto: self
                .profile_path
                .filter(|f| f.starts_with('/') && !f.contains(".."))
                .map(|f| format!("https://image.tmdb.org/t/p/w185{f}")),
        }
    }
}

fn pedir(caminho: &str, chave: &str) -> io::Result<String> {
    let url = format!("https://api.themoviedb.org/3/{caminho}");
    // A chave longa (v4) vai no cabeçalho; a curta (v3), no endereço.
    if chave.len() > 40 {
        rede::texto_com(&url, &[("Authorization", &format!("Bearer {chave}"))])
    } else {
        rede::texto_com(&format!("{url}&api_key={}", codificar(chave)), &[])
    }
}

fn tmdb(codigo: u32, serie: bool, chave: &str) -> io::Result<Tmdb> {
    let (tipo, creditos) = if serie {
        ("tv", "aggregate_credits")
    } else {
        ("movie", "credits")
    };
    let guardado = format!("tmdb3:{tipo}:{codigo}");
    let ler = |t: String| serde_json::from_str::<Tmdb>(&t).map_err(falha);
    if let Some(r) = dados::ler_copia_nova(&guardado, VALIDADE_TMDB).and_then(|t| ler(t).ok()) {
        return Ok(r);
    }
    let em = |lingua: &str, junto: &str| -> io::Result<Completo> {
        let t = pedir(
            &format!("{tipo}/{codigo}?language={lingua}&append_to_response={junto}"),
            chave,
        )?;
        serde_json::from_str(&t).map_err(falha)
    };
    let novo = || -> io::Result<Tmdb> {
        let mut r = em("pt-BR", &format!("external_ids,{creditos},recommendations"))?;
        if r.overview.trim().is_empty() {
            r.overview = em("en-US", "external_ids")?.overview;
        }
        Ok(r.into())
    };
    match novo() {
        Ok(r) => {
            dados::guardar_copia(&guardado, &serde_json::to_string(&r)?);
            Ok(r)
        }
        // Sem rede, vale a antiga.
        Err(e) => dados::ler_copia(&guardado).ok_or(e).and_then(ler),
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Busca {
    pub results: Vec<Candidato>,
    pub total_pages: u32,
}

/// Filmes trazem `title`; séries, `name`.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Candidato {
    pub id: u32,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    original_title: String,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    original_name: String,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    release_date: String,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    first_air_date: String,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    media_type: String,
    #[serde(deserialize_with = "ou_vazio", skip_serializing_if = "String::is_empty")]
    job: String,
    pub vote_count: u32,
    // Daqui para baixo, só para os filtros.
    #[serde(deserialize_with = "ou_vazio", skip_serializing)]
    pub vote_average: f32,
    #[serde(deserialize_with = "ou_vazio", skip_serializing)]
    pub popularity: f32,
    #[serde(deserialize_with = "ou_vazio", skip_serializing)]
    pub original_language: String,
    /// Nas listas vêm só os números; na página do título, com o nome.
    #[serde(deserialize_with = "ou_vazio", skip_serializing)]
    genre_ids: Vec<u32>,
    #[serde(deserialize_with = "ou_vazio", skip_serializing)]
    genres: Vec<Genero>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Genero {
    id: u32,
    #[serde(deserialize_with = "ou_vazio")]
    name: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Generos {
    genres: Vec<Genero>,
}

/// Número e nome dos gêneros; `tipo` é `movie` ou `tv`.
pub(crate) fn generos(tipo: &str, chave: &str) -> io::Result<Vec<(u32, String)>> {
    let r: Generos = consultar(&format!("genre/{tipo}/list?language=pt-BR"), chave)?;
    Ok(r.genres.into_iter().map(|g| (g.id, g.name)).collect())
}

/// Vinte títulos lançados no ano, a partir dos mais votados.
pub(crate) fn do_ano(serie: bool, ano: u16, pagina: u32, chave: &str) -> io::Result<Busca> {
    let (tipo, campo) = if serie {
        ("tv", "first_air_date_year")
    } else {
        ("movie", "primary_release_year")
    };
    let t = pedir(
        &format!("discover/{tipo}?language=pt-BR&sort_by=vote_count.desc&{campo}={ano}&page={pagina}"),
        chave,
    )?;
    serde_json::from_str(&t).map_err(falha)
}

/// Um título só, sem elenco nem o resto que a página dele usa.
pub(crate) fn titulo(serie: bool, codigo: u32, chave: &str) -> io::Result<Candidato> {
    let tipo = if serie { "tv" } else { "movie" };
    let t = pedir(&format!("{tipo}/{codigo}?language=pt-BR"), chave)?;
    serde_json::from_str(&t).map_err(falha)
}

impl Candidato {
    pub fn generos(&self) -> impl Iterator<Item = u32> + '_ {
        self.genre_ids.iter().copied().chain(self.genres.iter().map(|g| g.id))
    }

    /// Em português e o original, sem repetir.
    pub fn nomes(&self) -> impl Iterator<Item = &str> {
        let [a, b] = if self.title.is_empty() {
            [&self.name, &self.original_name]
        } else {
            [&self.title, &self.original_title]
        };
        [Some(a), Some(b).filter(|b| *b != a)]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|n| !n.is_empty())
    }

    fn obra(self, serie: bool) -> Obra {
        let ano = self.ano();
        let nomes = if serie {
            [self.name, self.original_name]
        } else {
            [self.title, self.original_title]
        };
        Obra {
            codigo: self.id,
            nomes,
            ano,
            serie,
        }
    }

    /// Nome igual em português ou no original.
    fn se_chama(&self, nome: &str) -> bool {
        let nome = normalizar(nome);
        !nome.is_empty()
            && [&self.title, &self.name, &self.original_title, &self.original_name]
                .iter()
                .any(|t| normalizar(t) == nome)
    }

    pub fn ano(&self) -> Option<i32> {
        let d = if self.release_date.is_empty() {
            &self.first_air_date
        } else {
            &self.release_date
        };
        d.get(..4)?.parse().ok()
    }
}

/// O número do título que a lista trouxe sem ele, lembrado para a próxima vez.
fn pelo_nome(p: &Procurado, chave: &str) -> io::Result<Option<u32>> {
    let tipo = if p.serie { "tv" } else { "movie" };
    let guardado = format!("tmdb-nome:{tipo}:{}", p.nome);
    if let Some(c) = dados::ler_copia(&guardado).and_then(|t| t.parse().ok()) {
        return Ok(Some(c));
    }
    let achado = achar(p, chave)?.map(|c| c.id);
    if let Some(c) = achado {
        dados::guardar_copia(&guardado, &c.to_string());
    }
    Ok(achado)
}

/// Procura no TMDB pelo nome e pelo ano.
pub(crate) fn achar(p: &Procurado, chave: &str) -> io::Result<Option<Candidato>> {
    let (nome, ano) = separar_ano(&p.nome);
    let (nome, numero) = separar_numero(nome);
    let ano = if ano.is_empty() { p.ano.as_str() } else { ano };
    if let Some(n) = numero
        && let Ok(c) = titulo(p.serie, n, chave)
        && c.se_chama(nome)
    {
        return Ok(Some(c));
    }
    let tipo = if p.serie { "tv" } else { "movie" };
    let buscar = |t: &str| -> io::Result<Vec<Candidato>> {
        let busca = format!("search/{tipo}?language=pt-BR&query={}", codificar(t));
        let r: Busca = serde_json::from_str(&pedir(&busca, chave)?).map_err(falha)?;
        Ok(r.results)
    };
    if let Some(c) = escolher(&buscar(nome)?, &[nome], ano) {
        return Ok(Some(c.clone()));
    }
    // "Título em português - Título original" é comum nas listas; os dois têm de bater.
    match nome.split_once(" - ") {
        Some((a, b)) => Ok(escolher(&buscar(b)?, &[a, b], ano).cloned()),
        None => Ok(None),
    }
}

/// Só aceita nome igual e ano próximo: a lista pode trazer o da estreia no Brasil. Sem o ano, nomes
/// repetidos ficam sem sinopse: melhor do que mostrar a de outro filme.
fn escolher<'a>(achados: &'a [Candidato], nomes: &[&str], ano: &str) -> Option<&'a Candidato> {
    let mut iguais = achados.iter().filter(|c| nomes.iter().all(|n| c.se_chama(n)));
    if let Ok(ano) = ano.parse::<i32>() {
        return iguais
            .filter(|c| c.ano().is_some_and(|a| (a - ano).abs() <= 2))
            .max_by_key(|c| c.vote_count);
    }
    let c = iguais.next()?;
    iguais.next().is_none().then_some(c)
}

/// Algumas listas põem o número do TMDB no fim: "Irmãos [542491]". E o idioma: "Irmãos Legendado".
pub(crate) fn separar_numero(nome: &str) -> (&str, Option<u32>) {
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
pub(crate) fn separar_ano(nome: &str) -> (&str, &str) {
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
        let _um_por_vez = trancar(&BAIXANDO);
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
        let numero = |v: &[Candidato], nomes: &[&str], ano: &str| escolher(v, nomes, ano).map(|c| c.id);
        assert_eq!(numero(&v, &["Tangled"], "2010"), Some(3));
        assert_eq!(numero(&v, &["Tangled"], "2012"), Some(3)); // o conhecido, com o ano trocado
        assert_eq!(numero(&v, &["Tangled"], "2002"), Some(2));
        assert_eq!(numero(&v, &["Tangled"], "1990"), None);
        assert_eq!(numero(&v, &["Tangled"], ""), None);
        assert_eq!(numero(&v, &["Tangled up"], ""), Some(1));
        assert_eq!(numero(&v, &["???"], ""), None);
        assert_eq!(numero(&v, &["Menina da Janela", "Camdaki Kız"], ""), Some(5));
        assert_eq!(numero(&v, &["Tangled Up", "Part. Fulano"], ""), None);
    }

    #[test]
    fn separa_o_numero_e_o_idioma() {
        assert_eq!(separar_numero("Irmãos [542491]"), ("Irmãos", Some(542_491)));
        assert_eq!(separar_numero("Hustlers Legendado"), ("Hustlers", None));
        assert_eq!(separar_numero("[REC]"), ("[REC]", None));
        assert_eq!(separar_numero("Filme [HD]"), ("Filme [HD]", None));
    }

    #[test]
    fn le_a_resposta_do_tmdb() {
        let t = r#"{"overview":"x","runtime":118,"release_date":null,"created_by":null,
            "belongs_to_collection":{"id":7,"name":"C","poster_path":null},
            "credits":{"cast":[{"id":1,"name":"Ana","character":"Bia (voice)","profile_path":"/a.jpg"},
                {"id":2,"name":"Edu","character":null,"profile_path":null}],
                "crew":[{"name":"Rui","job":"Director"},{"name":"Eva","job":"Editor"}]},
            "recommendations":{"results":[{"id":9,"title":"T","original_title":"O","release_date":"1999-01-02"}]}}"#;
        let r = Tmdb::from(serde_json::from_str::<Completo>(t).unwrap());
        // O que é guardado volta igual.
        let r: Tmdb = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!((r.runtime, r.autoria.as_slice()), (118, ["Rui".to_string()].as_slice()));
        assert_eq!(r.belongs_to_collection.unwrap().id, 7);
        let p: Vec<Pessoa> = r.elenco.into_iter().map(Ator::pessoa).collect();
        assert_eq!(p[0].papel, "Bia (voz)");
        assert_eq!(p[0].foto.as_deref(), Some("https://image.tmdb.org/t/p/w185/a.jpg"));
        assert_eq!((p[1].papel.as_str(), &p[1].foto), ("", &None));
        let o = r.recomendados.into_iter().next().unwrap().obra(false);
        assert_eq!((o.codigo, o.nomes, o.ano), (9, ["T".into(), "O".into()], Some(1999)));

        let t = r#"{"created_by":[{"name":"Lia"}],"aggregate_credits":{"cast":[{"id":1,"name":"Ana",
            "roles":[{"character":""},{"character":"Bia"}]}]}}"#;
        let r = Tmdb::from(serde_json::from_str::<Completo>(t).unwrap());
        assert_eq!(r.autoria, ["Lia"]);
        assert_eq!(r.elenco.into_iter().next().unwrap().pessoa().papel, "Bia");
    }
}
