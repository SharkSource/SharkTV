//! Acervo de filmes e séries no formato Saimo, fatiado por letra.

use super::*;
use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

/// Servidores (`base:`) do `indice.txt`.
#[derive(Clone, Debug, Default)]
pub struct Indice {
    pub bases: HashMap<u32, String>,
    /// Letra, filmes e séries.
    pub letras: Vec<(char, u32, u32)>,
}

impl Indice {
    pub fn ler(texto: &str) -> Self {
        let mut i = Self::default();
        for l in linhas(texto) {
            if let Some(resto) = l.strip_prefix("base:") {
                if let Some((n, url)) = resto.trim().split_once(char::is_whitespace)
                    && let Ok(n) = n.parse()
                {
                    i.bases.insert(n, url.trim().to_string());
                }
                continue;
            }
            let mut p = l.split('\t');
            if let (Some(letra), Some(f), Some(s)) = (p.next(), p.next(), p.next())
                && letra.chars().count() == 1
                && let (Ok(f), Ok(s)) = (f.trim().parse(), s.trim().parse())
            {
                i.letras.push((letra.chars().next().unwrap(), f, s));
            }
        }
        i
    }

    /// Resolve `base:resto` ou endereço completo.
    pub fn resolver(&self, fonte: &str) -> Option<String> {
        let fonte = fonte.trim();
        if eh_http(fonte) {
            return Some(fonte.to_string());
        }
        let (base, resto) = fonte.split_once(':')?;
        let base = self.bases.get(&base.parse().ok()?)?;
        if resto.is_empty() {
            return None;
        }
        let ponto = resto.rsplit('/').next().is_some_and(|u| u.contains('.'));
        Some(format!("{base}{resto}{}", if ponto { "" } else { ".mp4" }))
    }

    /// Fontes separadas por vírgula. A vírgula dentro de um endereço não separa.
    pub fn fontes(&self, texto: &str) -> Vec<Fonte> {
        let mut partes: Vec<String> = Vec::new();
        for p in texto.split(',') {
            let comeca = eh_http(p.trim())
                || p.trim()
                    .split_once(':')
                    .is_some_and(|(b, _)| !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()));
            match partes.last_mut() {
                Some(ultima) if !comeca => {
                    ultima.push(',');
                    ultima.push_str(p);
                }
                _ => partes.push(p.to_string()),
            }
        }
        partes
            .iter()
            .filter_map(|p| self.resolver(p))
            .map(Fonte::nova)
            .collect()
    }
}

/// Categorias de um título; ele pode ter mais de uma.
pub mod marca {
    pub const ANIME: u8 = 1;
    pub const DORAMA: u8 = 2;
    pub const NOVELA: u8 = 4;
    pub const INFANTIL: u8 = 8;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TipoTitulo {
    #[default]
    Filme,
    Serie,
    Anime,
    Dorama,
}

impl TipoTitulo {
    pub fn de(letra: &str) -> Option<Self> {
        Some(match letra {
            "f" => Self::Filme,
            "s" => Self::Serie,
            "a" => Self::Anime,
            "d" => Self::Dorama,
            _ => return None,
        })
    }

    pub fn eh_serie(self) -> bool {
        self != Self::Filme
    }

    /// Categoria que o próprio tipo já traz.
    pub fn marca(self) -> u8 {
        match self {
            Self::Anime => marca::ANIME,
            Self::Dorama => marca::DORAMA,
            _ => 0,
        }
    }

    fn sigla(self) -> &'static str {
        match self {
            Self::Filme => "f",
            _ => "s",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Versao {
    pub nome: &'static str,
    pub fontes: Vec<Fonte>,
}

pub fn nome_versao(v: &str) -> &'static str {
    if v.trim() == "leg" { "Legendado" } else { "Dublado" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Episodio {
    pub temporada: u16,
    pub numero: u16,
    pub nome: String,
    pub versoes: Vec<Versao>,
}

pub fn filme(texto: &str, titulo: &str, indice: &Indice) -> Vec<Versao> {
    let mut saida: Vec<Versao> = Vec::new();
    for l in linhas(texto) {
        let mut p = l.split('\t');
        if p.next() != Some(titulo) {
            continue;
        }
        for v in p {
            if let Some((nome, fontes)) = v.split_once('=') {
                somar(&mut saida, nome, indice.fontes(fontes));
            }
        }
    }
    saida
}

fn somar(versoes: &mut Vec<Versao>, nome: &str, fontes: Vec<Fonte>) {
    if fontes.is_empty() {
        return;
    }
    let nome = nome_versao(nome);
    match versoes.iter_mut().find(|v| v.nome == nome) {
        Some(v) => v.fontes.extend(fontes),
        None => versoes.push(Versao { nome, fontes }),
    }
}

/// Pedaço (`series-<LETRA>-<N>.txt`) onde os episódios da série estão.
pub fn pedaco(texto: &str, titulo: &str, ano: &str) -> Option<u32> {
    linhas(texto).find_map(|l| {
        let p: Vec<&str> = l.split('\t').collect();
        (p.len() >= 3 && p[0] == titulo && (ano.is_empty() || p[1] == ano))
            .then(|| p[2].trim().parse().ok())
            .flatten()
    })
}

/// Episódios de uma série em um pedaço ou em `redeflix/links-*.txt`.
pub fn episodios(texto: &str, titulo: &str, ano: &str, indice: &Indice) -> Vec<Episodio> {
    let mut saida: Vec<Episodio> = Vec::new();
    let mut dentro = false;
    for l in linhas(texto) {
        if let Some(cab) = l.strip_prefix('@') {
            if dentro {
                break;
            }
            let mut p = cab.split('\t');
            dentro = p.next() == Some(titulo) && (ano.is_empty() || p.next().is_none_or(|a| a.is_empty() || a == ano));
            continue;
        }
        if !dentro {
            continue;
        }
        let p: Vec<&str> = l.splitn(4, '\t').collect();
        let (Some(t), Some(e)) = (
            p.first().and_then(|t| t.trim().parse().ok()),
            p.get(1).and_then(|e| e.trim().parse().ok()),
        ) else {
            continue;
        };
        if p.len() < 4 {
            continue;
        }
        let fontes = indice.fontes(p[3]);
        match saida.iter_mut().find(|x| x.temporada == t && x.numero == e) {
            Some(x) => somar(&mut x.versoes, p[2], fontes),
            None => {
                let mut versoes = Vec::new();
                somar(&mut versoes, p[2], fontes);
                if !versoes.is_empty() {
                    saida.push(Episodio {
                        temporada: t,
                        numero: e,
                        nome: String::new(),
                        versoes,
                    });
                }
            }
        }
    }
    saida.sort_by_key(|e| (e.temporada, e.numero));
    saida
}

/// Cabeçalhos `@título ano id` de um arquivo `redeflix/links-*.txt`.
pub fn cabecalhos(texto: &str) -> impl Iterator<Item = (&str, &str)> {
    linhas(texto).filter_map(|l| {
        let mut p = l.strip_prefix('@')?.split('\t');
        Some((p.next()?, p.next().unwrap_or("")))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinhaBusca<'a> {
    pub titulo: &'a str,
    pub tipo: TipoTitulo,
    pub letra: char,
    pub ano: &'a str,
}

pub fn busca(texto: &str) -> impl Iterator<Item = LinhaBusca<'_>> {
    linhas(texto).filter_map(|l| {
        let mut p = l.split('\t');
        Some(LinhaBusca {
            titulo: p.next()?,
            tipo: TipoTitulo::de(p.next()?)?,
            letra: p.next()?.chars().next()?,
            ano: p.next().unwrap_or("").trim(),
        })
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Destaque {
    pub titulo: String,
    pub tipo: TipoTitulo,
    pub ano: String,
    pub capa: Option<String>,
}

pub fn destaques(texto: &str) -> Vec<(String, Vec<Destaque>)> {
    let mut base = String::new();
    let mut filas: Vec<(String, Vec<Destaque>)> = Vec::new();
    for l in linhas(texto) {
        if let Some(c) = l.strip_prefix("capa:") {
            base = c.trim().to_string();
            continue;
        }
        let p: Vec<&str> = l.split('\t').collect();
        if p[0] == "fila" {
            filas.push((p.get(1).unwrap_or(&"").to_string(), Vec::new()));
        } else if let (Some(tipo), Some(titulo), Some((_, itens))) = (TipoTitulo::de(p[0]), p.get(1), filas.last_mut())
        {
            itens.push(Destaque {
                titulo: (*titulo).to_string(),
                tipo,
                ano: p.get(3).unwrap_or(&"").to_string(),
                capa: p.get(4).and_then(|c| juntar_capa(&base, c)),
            });
        }
    }
    filas.retain(|(_, i)| !i.is_empty());
    filas
}

fn juntar_capa(base: &str, capa: &str) -> Option<String> {
    let capa = capa.trim();
    if capa.starts_with('/') {
        Some(format!("{}{capa}", base.trim_end_matches('/')))
    } else {
        eh_http(capa).then(|| capa.to_string())
    }
}

fn chave(tipo: &str, titulo: &str) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one((tipo, titulo))
}

/// Uma linha de `detalhes.txt` com as categorias de `categorias.txt`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Detalhe {
    /// 0 quando não se sabe.
    pub ano: u16,
    /// Nota do TMDB vezes 10; 0 quando não há.
    pub nota: u8,
    pub popular: u16,
    /// Idade mínima; 0 é livre.
    pub idade: Option<u8>,
    pais: [u8; 2],
    pub marcas: u8,
}

impl Detalhe {
    pub fn classificacao(&self) -> Option<String> {
        self.idade
            .map(|i| if i == 0 { "Livre".into() } else { format!("{i} anos") })
    }

    /// Nome do país em português; a sigla quando não é dos mais comuns.
    pub fn pais(&self) -> Option<&str> {
        let sigla = std::str::from_utf8(&self.pais)
            .ok()
            .filter(|s| s.is_ascii() && self.pais[0] != 0)?;
        Some(PAISES.iter().find(|p| p.0 == sigla).map_or(sigla, |p| p.1))
    }
}

const PAISES: [(&str, &str); 48] = [
    ("AR", "Argentina"),
    ("AT", "Áustria"),
    ("AU", "Austrália"),
    ("BE", "Bélgica"),
    ("BR", "Brasil"),
    ("CA", "Canadá"),
    ("CH", "Suíça"),
    ("CL", "Chile"),
    ("CN", "China"),
    ("CO", "Colômbia"),
    ("CZ", "Tchéquia"),
    ("DE", "Alemanha"),
    ("DK", "Dinamarca"),
    ("EG", "Egito"),
    ("ES", "Espanha"),
    ("FI", "Finlândia"),
    ("FR", "França"),
    ("GB", "Reino Unido"),
    ("GR", "Grécia"),
    ("HK", "Hong Kong"),
    ("HU", "Hungria"),
    ("ID", "Indonésia"),
    ("IE", "Irlanda"),
    ("IL", "Israel"),
    ("IN", "Índia"),
    ("IR", "Irã"),
    ("IS", "Islândia"),
    ("IT", "Itália"),
    ("JP", "Japão"),
    ("KR", "Coreia do Sul"),
    ("MX", "México"),
    ("NG", "Nigéria"),
    ("NL", "Países Baixos"),
    ("NO", "Noruega"),
    ("NZ", "Nova Zelândia"),
    ("PE", "Peru"),
    ("PH", "Filipinas"),
    ("PL", "Polônia"),
    ("PT", "Portugal"),
    ("RO", "Romênia"),
    ("RU", "Rússia"),
    ("SE", "Suécia"),
    ("TH", "Tailândia"),
    ("TR", "Turquia"),
    ("TW", "Taiwan"),
    ("UA", "Ucrânia"),
    ("US", "Estados Unidos"),
    ("ZA", "África do Sul"),
];

/// Ano, nota, classificação, país e categorias, em poucos bytes por título.
#[derive(Default)]
pub struct Detalhes(HashMap<u64, Detalhe, BuildHasherDefault<DefaultHasher>>);

impl Detalhes {
    pub fn ler(detalhes: &str, categorias: &str) -> Self {
        let mut d = Self::default();
        for l in linhas(detalhes).filter(|l| !l.starts_with("# ")) {
            let p: Vec<&str> = l.split('\t').collect();
            let campo = |i: usize| p.get(i).map_or("", |c| c.trim());
            if p.len() < 3 {
                continue;
            }
            let pais = campo(6).as_bytes();
            d.0.insert(
                chave(p[0], p[1]),
                Detalhe {
                    ano: campo(2).parse().unwrap_or(0),
                    nota: campo(3).parse::<f32>().map_or(0, |n| (n * 10.0).round() as u8),
                    popular: campo(5).parse::<f32>().map_or(0, |n| n as u16),
                    idade: match campo(4) {
                        "L" => Some(0),
                        t => t.parse().ok(),
                    },
                    pais: pais.get(..2).map_or([0; 2], |s| [s[0], s[1]]),
                    marcas: 0,
                },
            );
        }
        for l in linhas(categorias).filter(|l| !l.starts_with("# ")) {
            let mut p = l.split('\t');
            if let (Some(tipo), Some(titulo), Some(nomes)) = (p.next(), p.next(), p.next()) {
                let marcas = nomes.split(',').fold(0, |m, n| {
                    m | match n.trim() {
                        "anime" => marca::ANIME,
                        "dorama" => marca::DORAMA,
                        "novela" => marca::NOVELA,
                        "kids" => marca::INFANTIL,
                        _ => 0,
                    }
                });
                d.0.entry(chave(tipo, titulo)).or_default().marcas |= marcas;
            }
        }
        d
    }

    pub fn vazio(&self) -> bool {
        self.0.is_empty()
    }

    pub fn de(&self, tipo: TipoTitulo, titulo: &str) -> Detalhe {
        self.0.get(&chave(tipo.sigla(), titulo)).copied().unwrap_or_default()
    }
}

/// Minissérie em pé, com episódios de nome previsível.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Novelinha<'a> {
    pub titulo: &'a str,
    /// Endereço até antes do número do episódio.
    pub inicio: String,
    pub episodios: u16,
    pub legendada: bool,
    pub capa: Option<&'a str>,
    pub generos: &'a str,
    pub sinopse: &'a str,
}

pub fn novelinhas(texto: &str) -> Vec<Novelinha<'_>> {
    let mut base = "";
    let mut v = Vec::new();
    for l in linhas(texto) {
        if let Some(b) = l.strip_prefix("base:") {
            base = b.trim();
            continue;
        }
        let p: Vec<&str> = l.split('\t').map(str::trim).collect();
        let (true, Some(Ok(episodios))) = (p.len() >= 5 && !l.starts_with("# "), p.get(3).map(|e| e.parse::<u16>()))
        else {
            continue;
        };
        if !eh_http(base) || p[1].is_empty() || episodios == 0 {
            continue;
        }
        v.push(Novelinha {
            titulo: p[1],
            inicio: format!("{}/{}/episode-", base.trim_end_matches('/'), p[2]),
            episodios,
            legendada: p[4] == "leg",
            capa: p.get(5).copied().filter(|c| eh_http(c)),
            generos: p.get(6).unwrap_or(&""),
            sinopse: p.get(7).unwrap_or(&""),
        });
    }
    v
}

pub fn episodios_novelinha(inicio: &str, quantos: u16, legendada: bool) -> Vec<Episodio> {
    (1..=quantos)
        .map(|n| Episodio {
            temporada: 1,
            numero: n,
            nome: String::new(),
            versoes: vec![Versao {
                nome: if legendada { "Legendado" } else { "Dublado" },
                fontes: vec![Fonte::nova(format!("{inicio}{n:03}.mp4"))],
            }],
        })
        .collect()
}

/// `fichas.txt` sem copiar campos: um texto só e um índice de posições.
#[derive(Default)]
pub struct Fichas {
    texto: String,
    base: String,
    posicoes: HashMap<u64, u32, BuildHasherDefault<DefaultHasher>>,
}

impl Fichas {
    pub fn ler(texto: String) -> Self {
        let mut f = Self::default();
        let mut inicio = 0usize;
        for l in texto.split_inclusive('\n') {
            let linha = l.trim_end();
            if let Some(c) = linha.strip_prefix("capa:") {
                f.base = c.trim().to_string();
            } else if !linha.starts_with('#') {
                let mut p = linha.split('\t');
                if let (Some(tipo), Some(titulo)) = (p.next(), p.next()) {
                    f.posicoes.entry(chave(tipo, titulo)).or_insert(inicio as u32);
                }
            }
            inicio += l.len();
        }
        f.texto = texto;
        f
    }

    fn campos(&self, tipo: TipoTitulo, titulo: &str) -> Option<std::str::Split<'_, char>> {
        let p = *self.posicoes.get(&chave(tipo.sigla(), titulo))? as usize;
        self.texto[p..].lines().next().map(|l| l.split('\t'))
    }

    pub fn capa(&self, tipo: TipoTitulo, titulo: &str) -> Option<String> {
        let capa = self.campos(tipo, titulo)?.nth(3)?;
        juntar_capa(&self.base, capa)
    }

    pub fn generos(&self, tipo: TipoTitulo, titulo: &str) -> Option<String> {
        self.campos(tipo, titulo)?
            .nth(4)
            .filter(|g| !g.trim().is_empty())
            .map(|g| g.trim().replace(',', ", "))
    }

    /// Número do título no TMDB.
    pub fn codigo(&self, tipo: TipoTitulo, titulo: &str) -> Option<u32> {
        self.campos(tipo, titulo)?.nth(2)?.trim().parse().ok()
    }

    pub fn sinopse(&self, tipo: TipoTitulo, titulo: &str) -> Option<&str> {
        self.campos(tipo, titulo)?
            .nth(5)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// As novelinhas trazem a própria ficha; entram no fim, no mesmo formato.
    pub fn linha_de_novelinha(n: &Novelinha) -> String {
        format!(
            "s\t{}\t\t{}\t{}\t{}\n",
            n.titulo,
            n.capa.unwrap_or(""),
            n.generos,
            n.sinopse
        )
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const INDICE: &str =
        "base: 0 https://ex.com/movie/u/s/\nbase: 1 https://ex.com/series/u/s/\n#\t1\t0\t0\nA\t2\t1\t0\n";

    #[test]
    fn indice_e_fontes() {
        let i = Indice::ler(INDICE);
        assert_eq!(i.letras, vec![('#', 1, 0), ('A', 2, 1)]);
        let f = i.fontes("0:1001,1:9101/1/2,0:7.mkv,https://x/a,b.mp4,9:1");
        let u: Vec<&str> = f.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(
            u,
            [
                "https://ex.com/movie/u/s/1001.mp4",
                "https://ex.com/series/u/s/9101/1/2.mp4",
                "https://ex.com/movie/u/s/7.mkv",
                "https://x/a,b.mp4"
            ]
        );
    }

    #[test]
    fn filme_e_serie() {
        let i = Indice::ler(INDICE);
        let v = filme("A Casa (2026)\tdub=0:1\tleg=0:2\nOutro\tdub=0:3\n", "A Casa (2026)", &i);
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].nome, "Legendado");
        assert_eq!(pedaco("Serie\t2025\t3\t9\n", "Serie", "2025"), Some(3));
        let e = episodios(
            "@Outra\t2020\n1\t1\tdub\t1:5\n@Serie\t2025\n1\t2\tdub\t1:7\n1\t1\tdub\t1:6\n1\t1\tleg\t1:8\n@Mais\t\n1\t1\tdub\t1:9\n",
            "Serie",
            "2025",
            &i,
        );
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].versoes.len(), 2);
    }

    #[test]
    fn detalhes_e_categorias() {
        let d = Detalhes::ler(
            "# tipo\ttítulo\nf\t#Alive (2020)\t2020\t7.2\t16\t5\tKR\ns\tX\t2017\t\tL\t2\tZZ\n",
            "s\tX\tanime,kids\nf\tSó Categoria\tkids\n",
        );
        let a = d.de(TipoTitulo::Filme, "#Alive (2020)");
        assert_eq!((a.ano, a.nota, a.marcas), (2020, 72, 0));
        assert_eq!(
            (a.classificacao().unwrap(), a.pais().unwrap()),
            ("16 anos".into(), "Coreia do Sul")
        );
        let x = d.de(TipoTitulo::Anime, "X");
        assert_eq!(x.marcas, marca::ANIME | marca::INFANTIL);
        assert_eq!(
            (x.classificacao().unwrap(), x.pais().unwrap(), x.nota),
            ("Livre".into(), "ZZ", 0)
        );
        assert_eq!(d.de(TipoTitulo::Filme, "Só Categoria").marcas, marca::INFANTIL);
        assert_eq!(d.de(TipoTitulo::Filme, "Nada"), Detalhe::default());
    }

    #[test]
    fn novelinha_vira_serie() {
        let t = "base: https://ex.com/n/\n# id\ttítulo\n1\tA Herdeira\t2\t12\tleg\thttps://ex.com/c.jpg\tRomance,Drama\tEla volta.\n";
        let v = novelinhas(t);
        assert_eq!(v.len(), 1);
        let e = episodios_novelinha(&v[0].inicio, v[0].episodios, v[0].legendada);
        assert_eq!(e[6].versoes[0].fontes[0].url, "https://ex.com/n/2/episode-007.mp4");
        assert_eq!((e.len(), e[0].versoes[0].nome), (12, "Legendado"));
        let f = Fichas::ler(Fichas::linha_de_novelinha(&v[0]));
        assert_eq!(f.sinopse(TipoTitulo::Serie, "A Herdeira"), Some("Ela volta."));
        assert_eq!(
            f.capa(TipoTitulo::Serie, "A Herdeira").as_deref(),
            Some("https://ex.com/c.jpg")
        );
        assert_eq!(
            f.generos(TipoTitulo::Serie, "A Herdeira").as_deref(),
            Some("Romance, Drama")
        );
        assert_eq!(f.codigo(TipoTitulo::Serie, "A Herdeira"), None);
    }

    #[test]
    fn capas() {
        let f = Fichas::ler("capa: https://img/w342\nf\tFilme (2024)\t10\t/p.jpg\tAção,Drama\n".into());
        assert_eq!(
            f.capa(TipoTitulo::Filme, "Filme (2024)").unwrap(),
            "https://img/w342/p.jpg"
        );
        assert_eq!(f.generos(TipoTitulo::Filme, "Filme (2024)").unwrap(), "Ação, Drama");
        assert!(f.capa(TipoTitulo::Serie, "Filme (2024)").is_none());
        let d = destaques("capa: https://img\nfila\tEm alta\ns\tX\tX\t2025\t/a.jpg\nfila\tVazia\n");
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].1[0].capa.as_deref(), Some("https://img/a.jpg"));
    }
}
