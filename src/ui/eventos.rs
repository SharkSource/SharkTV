//! Jogos do dia em ordem de horário, com placar e o canal da lista que passa cada um.

use super::gravacoes::{JOGO, menu_de_acoes, opcoes, sinal};
use super::paginas::{carregando, pagina, recado, rolagem};
use super::tema::*;
use super::{Acao, Enviar, Janela, Message, ao};
use crate::sistema;
use nucleo::dados::{Dados, Marcado};
use nucleo::jogos::{Jogo, Situacao, Time};
use std::rc::Rc;
use windows_reactor::*;

const LINHA_JOGO: f64 = 64.0;
/// Botões de canal que cabem em uma linha.
const CANAIS: usize = 2;

/// Linha da lista: o nome de um grupo ou um jogo.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Linha {
    Grupo(&'static str),
    Jogo(u32),
}

/// Os jogos do dia: o que está no ar, o que ainda vem e o que acabou, cada parte por horário.
fn do_dia(jogos: &[Jogo], dia: i64, hoje: i64, todos: bool) -> Vec<Linha> {
    let partes = [
        ("No ar agora", Situacao::AoVivo),
        (if dia == hoje { "Mais tarde" } else { "" }, Situacao::Agendado),
        ("Encerrados", Situacao::Encerrado),
    ];
    let mut v = Vec::new();
    for (nome, situacao) in partes {
        let mut quais: Vec<u32> = (0u32..)
            .zip(jogos)
            .filter(|(_, j)| j.situacao == situacao && (todos || !j.canais.is_empty()))
            // Um jogo que passou da meia-noite continua no dia de hoje enquanto está no ar.
            .filter(|(_, j)| {
                if situacao == Situacao::AoVivo {
                    dia == hoje
                } else {
                    sistema::dia(j.inicio) == dia
                }
            })
            .map(|(i, _)| i)
            .collect();
        quais.sort_by_key(|&i| jogos[i as usize].inicio);
        if !quais.is_empty() && !nome.is_empty() {
            v.push(Linha::Grupo(nome));
        }
        v.extend(quais.into_iter().map(Linha::Jogo));
    }
    v
}

fn escudo(t: &Time) -> Option<Image> {
    let i = Image::new().source(t.escudo.as_deref()?).ok()?;
    Some(i.stretch(Stretch::Uniform).width(20.0).height(20.0))
}

/// `Flamengo 2 × 1 Vasco`, com os escudos quando há.
fn partida(j: &Jogo, c: &Cores) -> StackPanel {
    let com_placar =
        j.situacao != Situacao::Agendado && !(j.times[0].placar.is_empty() && j.times[1].placar.is_empty());
    let nome = |t: &Time| texto(&t.nome, CORPO).font_weight(FontWeight::SEMI_BOLD);
    let meio = if com_placar {
        texto(format!("{} × {}", j.times[0].placar, j.times[1].placar), CORPO).font_weight(FontWeight::SEMI_BOLD)
    } else {
        texto("×", CORPO).foreground(c.fraco)
    };
    let mut v: Vec<KeyedView> = Vec::with_capacity(5);
    v.extend(escudo(&j.times[0]).map(|i| keyed("e0", i)));
    v.push(keyed("t0", nome(&j.times[0])));
    v.push(keyed("meio", meio));
    v.push(keyed("t1", nome(&j.times[1])));
    v.extend(escudo(&j.times[1]).map(|i| keyed("e1", i)));
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .keyed_children(v)
}

fn canais(j: &Jogo, c: &Cores, e: &Enviar) -> View {
    if j.canais.is_empty() {
        return texto("Fora da sua lista", LEGENDA).foreground(c.fraco).into();
    }
    if j.situacao == Situacao::Encerrado {
        return linha(format!("Passou em {}", j.canais.join(", ")), LEGENDA)
            .max_width(280.0)
            .foreground(c.fraco)
            .into();
    }
    // O resto dos canais fica no menu do último botão.
    let mut v: Vec<KeyedView> = j
        .canais
        .iter()
        .take(CANAIS)
        .map(|n| {
            keyed(
                n.as_str(),
                Button::new()
                    .height(32.0)
                    .max_width(136.0)
                    .padding(Thickness::xy(12.0, 0.0))
                    .automation_name(format!("Assistir em {n}"))
                    .on_click(ao(e, Acao::Assistir(n.clone())))
                    .content(linha(n, LEGENDA)),
            )
        })
        .collect();
    let resto: Vec<String> = j.canais.iter().skip(CANAIS).cloned().collect();
    if !resto.is_empty() {
        let itens: Vec<MenuItem> = resto
            .iter()
            .enumerate()
            .map(|(i, n)| MenuItem::item(i, n.as_str()))
            .collect();
        let rotulo = format!("+{}", resto.len());
        v.push(keyed(
            "mais",
            Button::new()
                .height(32.0)
                .padding(Thickness::xy(8.0, 0.0))
                .automation_name("Mais canais")
                .content(rotulo)
                .menu(Menu::new(
                    itens,
                    e.callback(move |k: Key| {
                        let i = (0..resto.len()).find(|&i| Key::from(i) == k).unwrap_or(0);
                        Message::Acao(Acao::Assistir(resto[i].clone()))
                    }),
                )),
        ));
    }
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .keyed_children(v)
        .into()
}

/// Sino dos jogos que ainda vêm: avisa ou grava pelo primeiro canal da lista que passa o jogo.
fn lembrete(j: &Jogo, dados: &Dados, e: &Enviar) -> Option<View> {
    let canal = j.canais.first().filter(|_| j.situacao == Situacao::Agendado)?;
    let marcado = j.canais.iter().find_map(|c| dados.marcado(c, j.inicio));
    let m = Marcado {
        canal: marcado.map_or(canal, |m| &m.canal).clone(),
        nome: format!("{} x {}", j.times[0].nome, j.times[1].nome),
        inicio: j.inicio,
        fim: j.inicio + JOGO,
        gravar: false,
        serie: Vec::new(),
    };
    let nome = format!("Avisar ou gravar {}", m.nome);
    let desenho = match marcado {
        Some(m) => icone(sinal(m), 16.0).foreground(ThemeBrush::Accent),
        None => icone(glifo::SINO, 16.0),
    };
    Some(
        Button::new()
            .style(ButtonStyle::Subtle)
            .width(40.0)
            .height(32.0)
            .padding(0.0)
            .automation_name(&nome)
            .content(desenho)
            .menu(menu_de_acoes(opcoes(&m, marcado, None), e))
            .tooltip(match marcado {
                Some(m) if m.gravar => "Vai ser gravado",
                Some(_) => "Com aviso",
                None => "Avisar ou gravar",
            }),
    )
}

fn linha_do_jogo(j: &Jogo, dados: &Dados, c: &Cores, e: &Enviar) -> View {
    let mut botoes = vec![keyed("canais", canais(j, c, e))];
    if let Some(b) = lembrete(j, dados, e) {
        botoes.insert(0, keyed("lembrete", b));
    }
    let quando: View = match j.situacao {
        // O minuto da partida, quando a ESPN o informa.
        Situacao::AoVivo if j.tempo.is_empty() => no_ar(sistema::hora(j.inicio), CORPO, c.vivo).into(),
        Situacao::AoVivo => no_ar(&j.tempo, CORPO, c.vivo).into(),
        Situacao::Agendado => texto(sistema::hora(j.inicio), CORPO)
            .font_weight(FontWeight::SEMI_BOLD)
            .into(),
        Situacao::Encerrado => texto(sistema::hora(j.inicio), CORPO).foreground(c.fraco).into(),
    };
    cartao()
        .height(LINHA_JOGO)
        .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
        .padding(Thickness::xy(16.0, 0.0))
        .content(
            Grid::new()
                .column_spacing(16.0)
                .columns([GridLength::Pixel(88.0), GridLength::STAR, GridLength::Auto])
                .children((
                    Grid::new().children((quando,)),
                    StackPanel::new()
                        .grid_column(1)
                        .spacing(4.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children((partida(j, c), linha(&j.liga, LEGENDA).foreground(c.fraco))),
                    StackPanel::new()
                        .grid_column(2)
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .keyed_children(botoes),
                )),
        )
        .into()
}

impl Janela {
    pub(super) fn pagina_de_eventos(&self, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let ev = &self.eventos;
        let hoje = sistema::dia(sistema::agora());
        let dias = [("Hoje", hoje), ("Amanhã", hoje + 1)].map(|(n, d)| (n, do_dia(&ev.jogos, d, hoje, ev.todos)));
        let filtros = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(16.0)
            .children((
                pilulas(
                    dias.iter()
                        .enumerate()
                        .map(|(i, (nome, v))| {
                            let n = v.iter().filter(|l| matches!(l, Linha::Jogo(_))).count();
                            let rotulo = if n == 0 {
                                nome.to_string()
                            } else {
                                format!("{nome} ({n})")
                            };
                            (rotulo, ev.aba == i, ao(e, Acao::AbaEventos(i)))
                        })
                        .collect(),
                ),
                CheckBox::new()
                    .content("Só nos meus canais")
                    .is_checked(!ev.todos)
                    .on_is_checked_changed(
                        e.callback(|s: Option<bool>| Message::Acao(Acao::SoMeusCanais(s.unwrap_or(false)))),
                    ),
            ));
        let linhas = dias[ev.aba.min(1)].1.clone();
        let corpo = if ev.quando.is_none() {
            carregando()
        } else if linhas.is_empty() {
            let detalhe = if ev.todos {
                "Nenhum jogo neste dia."
            } else {
                "Nenhum jogo nos canais da sua lista. Desmarque “Só nos meus canais” para ver os outros."
            };
            recado("Nenhum jogo aqui", detalhe, &c)
        } else {
            let (jogos, dados, envio) = (Rc::clone(&ev.jogos), Rc::clone(&self.dados), e.clone());
            rolagem(
                ItemsRepeater::new()
                    .virtual_source(VirtualSource::new(
                        self.versao,
                        linhas.len(),
                        |i| i,
                        move |i| match linhas[i] {
                            Linha::Jogo(j) => linha_do_jogo(&jogos[j as usize], &dados, &c, &envio),
                            Linha::Grupo(nome) => texto(nome, CORPO)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .margin(Thickness::new(0.0, if i == 0 { 0.0 } else { 20.0 }, 0.0, 8.0))
                                .automation_heading_level(AutomationHeadingLevel::Level2)
                                .into(),
                        },
                    ))
                    .margin(Thickness::new(MARGEM, 0.0, MARGEM, 12.0)),
            )
            .into()
        };
        let corpo = Grid::new().keyed_children([keyed(ev.aba.to_string(), corpo)]);
        pagina("Eventos", Some(filtros.into()), corpo)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn dia_em_ordem() {
        let hoje = 20_000;
        // Meio-dia, longe da virada em qualquer fuso do Brasil.
        let as_horas = |dia: i64, h: i64| dia * 86400 + h * 3600 - sistema::fuso();
        let jogo = |inicio, situacao, canal: &str| Jogo {
            inicio,
            liga: String::new(),
            situacao,
            tempo: String::new(),
            times: [0, 1].map(|_| Time {
                nome: String::new(),
                placar: String::new(),
                escudo: None,
            }),
            canais: if canal.is_empty() { vec![] } else { vec![canal.into()] },
        };
        let j = [
            jogo(as_horas(hoje, 21), Situacao::Agendado, "A"),
            jogo(as_horas(hoje, 18), Situacao::Agendado, "B"),
            jogo(as_horas(hoje, 15), Situacao::AoVivo, "C"),
            jogo(as_horas(hoje, 10), Situacao::Encerrado, ""),
            jogo(as_horas(hoje + 1, 16), Situacao::Agendado, "D"),
        ];
        let l = |n| Linha::Grupo(n);
        assert_eq!(
            do_dia(&j, hoje, hoje, false),
            [
                l("No ar agora"),
                Linha::Jogo(2),
                l("Mais tarde"),
                Linha::Jogo(1),
                Linha::Jogo(0)
            ]
        );
        assert_eq!(do_dia(&j, hoje, hoje, true).last(), Some(&Linha::Jogo(3)));
        assert_eq!(do_dia(&j, hoje + 1, hoje, true), [Linha::Jogo(4)]);
    }
}
