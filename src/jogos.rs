//! Jogos do dia: o guia da lista diz em que canal passam e a ESPN dá placar e escudos.

use crate::formato::guia::Guia;
use crate::formato::{Canal, normalizar};
use crate::rede;
use serde::Deserialize;
use std::thread;

const DIA: i64 = 86400;
/// O mesmo jogo no guia e no placar pode começar com esta diferença.
const FOLGA: i64 = 4 * 3600;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Situacao {
    AoVivo,
    #[default]
    Agendado,
    Encerrado,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Time {
    pub nome: String,
    pub placar: String,
    pub escudo: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Jogo {
    pub inicio: i64,
    pub liga: String,
    pub situacao: Situacao,
    /// Tempo de jogo, como `67'`.
    pub tempo: String,
    pub times: [Time; 2],
    /// Canais da lista que passam o jogo.
    pub canais: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Pagina {
    leagues: Vec<Liga>,
    events: Vec<Evento>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Liga {
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Evento {
    date: String,
    status: Status,
    competitions: Vec<Partida>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Status {
    display_clock: Option<String>,
    period: u32,
    #[serde(rename = "type")]
    tipo: TipoStatus,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TipoStatus {
    state: String,
    short_detail: Option<String>,
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Partida {
    alt_game_note: Option<String>,
    competitors: Vec<Competidor>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Competidor {
    home_away: Option<String>,
    score: Option<String>,
    team: Equipe,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Equipe {
    display_name: Option<String>,
    logo: Option<String>,
}

/// Dias desde 1970 de uma data do calendário.
fn dias(a: i64, m: i64, d: i64) -> i64 {
    let a = if m <= 2 { a - 1 } else { a };
    let era = a.div_euclid(400);
    let ano = a - era * 400;
    let dia = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + ano * 365 + ano / 4 - ano / 100 + dia - 719_468
}

/// Ano, mês e dia de um número de dias desde 1970.
pub fn data(dias: i64) -> (i64, u32, u32) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let d = z - era * 146_097;
    let ano = (d - d / 1460 + d / 36_524 - d / 146_096) / 365;
    let dia = d - (365 * ano + ano / 4 - ano / 100);
    let m = (5 * dia + 2) / 153;
    let mes = if m < 10 { m + 3 } else { m - 9 };
    let ano = ano + era * 400 + i64::from(mes <= 2);
    (ano, mes as u32, (dia - (153 * m + 2) / 5 + 1) as u32)
}

/// `2026-12-26T12:30Z` em segundos desde 1970.
fn momento(t: &str) -> Option<i64> {
    let n = |de: usize, ate: usize| t.get(de..ate)?.parse::<i64>().ok();
    Some(dias(n(0, 4)?, n(5, 7)?, n(8, 10)?) * DIA + n(11, 13)? * 3600 + n(14, 16)? * 60)
}

fn ler(texto: &str) -> Vec<Jogo> {
    let p: Pagina = serde_json::from_str(texto).unwrap_or_default();
    // Na página que junta todos os campeonatos, o nome vem em cada partida.
    let liga = match &p.leagues[..] {
        [l] => l.name.clone().unwrap_or_default(),
        _ => String::new(),
    };
    p.events
        .into_iter()
        .filter_map(|e| {
            let inicio = momento(&e.date)?;
            let c = e.competitions.into_iter().next()?;
            let mut times: Vec<(bool, Time)> = c
                .competitors
                .into_iter()
                .filter_map(|c| {
                    Some((
                        c.home_away.as_deref() != Some("home"),
                        Time {
                            nome: c.team.display_name?,
                            placar: c.score.unwrap_or_default(),
                            escudo: c.team.logo.filter(|l| l.starts_with("https://")),
                        },
                    ))
                })
                .collect();
            times.sort_by_key(|t| t.0);
            let [(_, casa), (_, fora)]: [(bool, Time); 2] = times.try_into().ok()?;
            let nome = e.status.tipo.name.as_deref().unwrap_or("");
            if ["CANCELED", "POSTPONED", "ABANDONED"].iter().any(|x| nome.contains(x)) {
                return None;
            }
            let situacao = match e.status.tipo.state.as_str() {
                "in" => Situacao::AoVivo,
                "post" => Situacao::Encerrado,
                _ => Situacao::Agendado,
            };
            let relogio = e.status.display_clock.unwrap_or_default();
            let tempo = match situacao {
                Situacao::AoVivo if nome.contains("HALFTIME") => "Intervalo".into(),
                Situacao::AoVivo if relogio.contains('\'') => relogio,
                Situacao::AoVivo if e.status.period > 0 => format!("{}º período · {relogio}", e.status.period),
                Situacao::AoVivo => e.status.tipo.short_detail.unwrap_or_default(),
                _ => String::new(),
            };
            Some(Jogo {
                inicio,
                liga: c
                    .alt_game_note
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| liga.clone()),
                situacao,
                tempo,
                times: [casa, fora],
                canais: Vec::new(),
            })
        })
        .collect()
}

/// Placares de ontem, hoje e amanhã. O dia da ESPN é o dos
/// Estados Unidos, por isso o de ontem também entra.
pub fn placares(agora: i64) -> Vec<Jogo> {
    let hoje = agora.div_euclid(DIA);
    let mut enderecos = Vec::new();
    for esporte in ["soccer/all", "basketball/nba"] {
        for d in hoje - 1..=hoje + 1 {
            let (a, m, d) = data(d);
            enderecos.push(format!("{esporte}/scoreboard?dates={a}{m:02}{d:02}&"));
        }
    }
    enderecos.push("football/nfl/scoreboard?".into());
    let mut v: Vec<Jogo> = thread::scope(|s| {
        let pedidos: Vec<_> = enderecos
            .iter()
            .map(|e| {
                s.spawn(move || {
                    let url = format!("https://site.api.espn.com/apis/site/v2/sports/{e}lang=pt&region=br&limit=300");
                    rede::texto(&url).map(|t| ler(&t)).unwrap_or_default()
                })
            })
            .collect();
        pedidos.into_iter().flat_map(|p| p.join().unwrap_or_default()).collect()
    });
    v.sort_by(|a, b| (a.inicio, &a.times[0].nome).cmp(&(b.inicio, &b.times[0].nome)));
    v.dedup_by(|a, b| a.inicio == b.inicio && a.times[0].nome == b.times[0].nome);
    v
}

/// Siglas que uns escrevem e outros não.
const SIGLAS: [&str; 26] = [
    "fc",
    "ec",
    "sc",
    "cf",
    "ac",
    "afc",
    "cd",
    "ca",
    "ad",
    "se",
    "cr",
    "fk",
    "sk",
    "sp",
    "rj",
    "de",
    "do",
    "da",
    "e",
    "the",
    "clube",
    "club",
    "esporte",
    "futebol",
    "feminino",
    "masculino",
];

fn mesmo_time(a: &str, b: &str) -> bool {
    let partes = |t: &str| -> Vec<String> {
        let n = normalizar(t);
        let v: Vec<String> = n
            .split(' ')
            .filter(|p| !SIGLAS.contains(p))
            .map(str::to_string)
            .collect();
        if v.is_empty() { vec![n] } else { v }
    };
    let (a, b) = (partes(a), partes(b));
    let dentro = |x: &[String], y: &[String]| x.iter().all(|p| y.contains(p));
    dentro(&a, &b) || dentro(&b, &a) || (a[0] == b[0] && a[0].chars().count() >= 5)
}

/// Os dois times e o campeonato, quando o nome do programa é de um jogo.
fn confronto(nome: &str) -> Option<(&str, &str, &str)> {
    let i = nome.find(" x ").or_else(|| nome.find(" X "))?;
    let (antes, depois) = (&nome[..i], &nome[i + 3..]);
    if depois.contains(" x ") {
        return None;
    }
    let corte = antes
        .rfind(": ")
        .map(|p| p + 2)
        .into_iter()
        .chain(antes.rfind(" - ").map(|p| p + 3))
        .max();
    let casa = &antes[corte.unwrap_or(0)..];
    let fim = [" - ", " | ", " (", ", "]
        .iter()
        .filter_map(|s| depois.find(s))
        .min()
        .unwrap_or(depois.len());
    let liga = depois[fim..].trim_matches([' ', '-', '|', '(', ')', ',']);
    let liga = if liga.is_empty() {
        antes[..corte.unwrap_or(0)].trim_matches([' ', '-', ':'])
    } else {
        liga
    };
    let liga = liga.split(" - ").find(|l| normalizar(l) != "ao vivo").unwrap_or("");
    let (casa, fora) = (casa.trim(), depois[..fim].trim());
    (!casa.is_empty() && !fora.is_empty()).then_some((casa, fora, liga))
}

/// Junta os canais aos placares e acrescenta os esportes que a ESPN não cobre.
pub fn juntar(mut jogos: Vec<Jogo>, guia: &Guia, canais: &[Canal], agora: i64) -> Vec<Jogo> {
    for c in canais {
        for p in guia.grade(&c.nome) {
            if p.1 < agora || p.0 > agora + 2 * DIA {
                continue;
            }
            let Some((casa, fora, liga)) = confronto(&p.2) else {
                continue;
            };
            let texto = format!(" {} {} ", normalizar(&p.2), normalizar(&p.3));
            let tem = |v: &[&str]| v.iter().any(|x| texto.contains(&format!(" {x} ")));
            if tem(&[
                "vt",
                "reprise",
                "reveja",
                "compacto",
                "melhores momentos",
                "pre jogo",
                "pos jogo",
            ]) {
                continue;
            }
            let nomes = |j: &Jogo| {
                let [a, b] = &j.times;
                (mesmo_time(&a.nome, casa) && mesmo_time(&b.nome, fora))
                    || (mesmo_time(&a.nome, fora) && mesmo_time(&b.nome, casa))
            };
            let achado = jogos
                .iter()
                .position(|j| (j.inicio - p.0).abs() < FOLGA && j.situacao != Situacao::Encerrado && nomes(j));
            if let Some(i) = achado {
                if !jogos[i].canais.contains(&c.nome) {
                    jogos[i].canais.push(c.nome.clone());
                }
                continue;
            }
            // Futebol que a ESPN não tem neste horário é reprise de jogo antigo.
            let outros = [
                "volei",
                "voleibol",
                "superliga",
                "basquete",
                "nbb",
                "futsal",
                "handebol",
                "rugby",
                "tenis",
                "hoquei",
                "nhl",
                "beach soccer",
                "futebol de areia",
            ];
            if !tem(&outros) || p.1 - p.0 < 40 * 60 {
                continue;
            }
            let time = |n: &str| Time {
                nome: n.into(),
                ..Time::default()
            };
            jogos.push(Jogo {
                inicio: p.0,
                liga: liga.into(),
                situacao: if p.0 <= agora {
                    Situacao::AoVivo
                } else {
                    Situacao::Agendado
                },
                tempo: String::new(),
                times: [time(casa), time(fora)],
                canais: vec![c.nome.clone()],
            });
        }
    }
    jogos.sort_by_key(|j| {
        (
            j.situacao,
            if j.situacao == Situacao::Encerrado {
                -j.inicio
            } else {
                j.inicio
            },
        )
    });
    jogos
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn datas() {
        assert_eq!(momento("1970-01-02T00:01Z"), Some(DIA + 60));
        assert_eq!(momento("2026-12-26T12:30Z"), Some(1_798_288_200));
        assert_eq!(data(momento("2028-02-29T00:00Z").unwrap() / DIA), (2028, 2, 29));
        assert_eq!(momento("hoje"), None);
    }

    #[test]
    fn nomes_de_jogo() {
        assert_eq!(
            confronto("Final: Grêmio x Palmeiras - Copa do Brasil"),
            Some(("Grêmio", "Palmeiras", "Copa do Brasil"))
        );
        assert_eq!(
            confronto("NBA: Boston Celtics x Miami Heat"),
            Some(("Boston Celtics", "Miami Heat", "NBA"))
        );
        assert_eq!(
            confronto("Hull City x Liverpool - Ao Vivo"),
            Some(("Hull City", "Liverpool", ""))
        );
        assert_eq!(confronto("Homem vs. Comida"), None);
        assert!(mesmo_time("Red Bull Bragantino", "Bragantino"));
        assert!(mesmo_time("Athletico Paranaense", "Athletico-PR"));
        assert!(!mesmo_time("Real Madrid", "Real Sociedad"));
        assert!(!mesmo_time("Internacional", "Internazionale"));
    }

    #[test]
    fn canal_entra_no_jogo_certo() {
        let agora = 1_798_288_200;
        let texto = r#"{"leagues":[{"id":"600"},{}],"events":[{"date":"2026-12-26T12:30Z",
            "status":{"displayClock":"12'","period":1,"type":{"state":"in","name":"STATUS_FIRST_HALF"}},
            "competitions":[{"altGameNote":"Premier League","competitors":[
            {"homeAway":"away","score":"1","team":{"displayName":"Leeds United"}},
            {"homeAway":"home","score":"0","team":{"displayName":"Aston Villa","logo":"https://x/a.png"}}]}]}]}"#;
        let jogos = ler(texto);
        assert_eq!(jogos[0].times[0].nome, "Aston Villa");
        let epg = format!(
            r#"{{"g":{{"e":[[{},{},"Aston Villa x Leeds - Campeonato Inglês",""],[{},{},"Santos x Palmeiras","Esporte"],[{},{},"Minas x Praia Clube","Superliga de Vôlei"]]}}}}"#,
            agora - 1800,
            agora + 7200,
            agora + 7200,
            agora + 14400,
            agora + 14400,
            agora + 21600
        );
        let guia = Guia::montar("guiadetv\tESPN\te\n", &epg);
        let canais = [Canal {
            nome: "ESPN HD".into(),
            ..Canal::default()
        }];
        let v = juntar(jogos, &guia, &canais, agora);
        assert_eq!(v.len(), 2);
        assert_eq!(
            (v[0].situacao, v[0].tempo.as_str(), v[0].canais[0].as_str()),
            (Situacao::AoVivo, "12'", "ESPN HD")
        );
        assert_eq!(
            (v[1].times[0].nome.as_str(), v[1].situacao),
            ("Minas", Situacao::Agendado)
        );
    }
}
