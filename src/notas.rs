//! Nota do IMDb, página do título lá e sinopse em português.
//!
//! A nota vem do arquivo diário que o IMDb oferece para uso pessoal, guardado no computador; o
//! número do IMDb vem do Wikidata. Nenhum dos dois pede chave. A sinopse vem do TMDB, com a chave
//! gratuita do próprio usuário.

use crate::dados;
use crate::rede::{self, falha};
use serde::Deserialize;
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
    /// A chave do TMDB não foi aceita.
    pub chave_recusada: bool,
}

/// Demora: fora da thread da janela. O que não for encontrado fica vazio.
pub fn buscar(codigo: u32, serie: bool, chave: &str) -> Info {
    let mut info = Info::default();
    if !chave.trim().is_empty() {
        match tmdb(codigo, serie, chave.trim()) {
            Ok(r) => {
                info.sinopse = Some(r.overview).filter(|s| !s.trim().is_empty());
                info.imdb = r.external_ids.imdb_id.filter(|i| eh_codigo(i));
            }
            Err(e) => info.chave_recusada = e.kind() == io::ErrorKind::PermissionDenied,
        }
    }
    if info.imdb.is_none() {
        info.imdb = wikidata(codigo, serie);
    }
    info.nota = info.imdb.as_deref().and_then(nota);
    info
}

fn eh_codigo(t: &str) -> bool {
    t.strip_prefix("tt")
        .is_some_and(|n| n.len() >= 7 && n.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tmdb {
    overview: String,
    external_ids: Codigos,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Codigos {
    imdb_id: Option<String>,
}

fn tmdb(codigo: u32, serie: bool, chave: &str) -> io::Result<Tmdb> {
    let tipo = if serie { "tv" } else { "movie" };
    let guardado = format!("tmdb:{tipo}:{codigo}");
    if let Some(t) = dados::ler_copia(&guardado) {
        return serde_json::from_str(&t).map_err(falha);
    }
    let pedir = |lingua: &str| -> io::Result<String> {
        let url =
            format!("https://api.themoviedb.org/3/{tipo}/{codigo}?language={lingua}&append_to_response=external_ids");
        // A chave longa (v4) vai no cabeçalho; a curta (v3), no endereço.
        if chave.len() > 40 {
            rede::texto_com(&url, &[("Authorization", &format!("Bearer {chave}"))])
        } else {
            rede::texto_com(&format!("{url}&api_key={chave}"), &[])
        }
    };
    let mut t = pedir("pt-BR")?;
    let mut r: Tmdb = serde_json::from_str(&t).map_err(falha)?;
    if r.overview.trim().is_empty() {
        t = pedir("en-US")?;
        r = serde_json::from_str(&t).map_err(falha)?;
    }
    let resumo = serde_json::json!({ "overview": r.overview, "external_ids": { "imdb_id": r.external_ids.imdb_id } });
    dados::guardar_copia(&guardado, &resumo.to_string());
    Ok(r)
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
}
