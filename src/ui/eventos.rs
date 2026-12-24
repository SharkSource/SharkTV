//! Jogos do dia, com placar e o canal da lista que passa cada um.

use super::cartoes::{self, colunas};
use super::paginas::{carregando, pagina, recado, rolagem};
use super::tema::*;
use super::{Acao, Enviar, Janela, Message, ao};
use crate::sistema;
use nucleo::jogos::{Jogo, Situacao, Time};
use std::rc::Rc;
use windows_reactor::*;

const LARGURA_JOGO: f64 = 320.0;
const ALTURA_JOGO: f64 = 188.0;
/// Botões de canal que cabem em um cartão.
const CANAIS: usize = 2;

/// Aba em que o jogo aparece; `None` para os de outros dias.
fn aba(j: &Jogo, hoje: i64) -> Option<usize> {
    let dia = sistema::dia(j.inicio) - hoje;
    match j.situacao {
        Situacao::AoVivo => Some(0),
        Situacao::Agendado if dia == 0 => Some(1),
        Situacao::Agendado if dia == 1 => Some(2),
        Situacao::Encerrado if dia == 0 => Some(3),
        _ => None,
    }
}

fn time(t: &Time, com_placar: bool) -> Grid {
    let escudo: View = match t.escudo.as_deref().and_then(|u| Image::new().source(u).ok()) {
        Some(i) => i.stretch(Stretch::Uniform).width(26.0).height(26.0).into(),
        None => Border::new()
            .width(26.0)
            .height(26.0)
            .corner_radius(13.0)
            .background(ThemeBrush::CardStroke)
            .content(
                texto(t.nome.chars().next().unwrap_or(' ').to_string(), LEGENDA)
                    .horizontal_alignment(HorizontalAlignment::Center),
            )
            .into(),
    };
    Grid::new()
        .column_spacing(10.0)
        .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
        .children((
            Grid::new().children((escudo,)),
            linha(&t.nome, CORPO).grid_column(1),
            texto(if com_placar { t.placar.as_str() } else { "" }, SUBTITULO)
                .font_weight(FontWeight::SEMI_BOLD)
                .grid_column(2),
        ))
}

fn cartao_do_jogo(j: &Jogo, c: &Cores, e: &Enviar) -> View {
    let quando = match j.situacao {
        Situacao::AoVivo if j.tempo.is_empty() => "Ao vivo".to_string(),
        Situacao::AoVivo => format!("Ao vivo · {}", j.tempo),
        Situacao::Agendado => sistema::hora(j.inicio),
        Situacao::Encerrado => "Encerrado".into(),
    };
    let selo = texto(quando, LEGENDA).font_weight(FontWeight::SEMI_BOLD).grid_column(1);
    let selo = if j.situacao == Situacao::AoVivo {
        selo.foreground(ThemeBrush::Accent)
    } else {
        selo
    };
    let com_placar = j.situacao != Situacao::Agendado;
    let base: View = if j.canais.is_empty() {
        texto("Fora dos canais da sua lista", LEGENDA)
            .foreground(c.fraco)
            .into()
    } else if j.situacao == Situacao::Encerrado {
        linha(format!("Passou em {}", j.canais.join(", ")), LEGENDA)
            .foreground(c.fraco)
            .into()
    } else {
        // O resto dos canais fica no menu do último botão.
        let mut v: Vec<KeyedView> = j
            .canais
            .iter()
            .take(CANAIS)
            .map(|n| {
                keyed(
                    n.as_str(),
                    Button::new()
                        .height(30.0)
                        .max_width(126.0)
                        .padding(Thickness::xy(10.0, 0.0))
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
                    .height(30.0)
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
            .spacing(6.0)
            .keyed_children(v)
            .into()
    };
    cartao()
        .padding(Thickness::xy(16.0, 12.0))
        .content(
            Grid::new()
                .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                .children((
                    Grid::new()
                        .column_spacing(8.0)
                        .columns([GridLength::STAR, GridLength::Auto])
                        .children((linha(&j.liga, LEGENDA).foreground(c.fraco), selo)),
                    StackPanel::new()
                        .grid_row(1)
                        .spacing(8.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children((time(&j.times[0], com_placar), time(&j.times[1], com_placar))),
                    Grid::new().grid_row(2).height(30.0).children((base,)),
                )),
        )
        .into()
}

impl Janela {
    pub(super) fn pagina_de_eventos(&self, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let ev = &self.eventos;
        let hoje = sistema::dia(sistema::agora());
        let mut abas: [Vec<u32>; 4] = Default::default();
        for (i, j) in ev.jogos.iter().enumerate() {
            if (ev.todos || !j.canais.is_empty())
                && let Some(a) = aba(j, hoje)
            {
                abas[a].push(i as u32);
            }
        }
        let filtros = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(16.0)
            .children((
                pilulas(
                    ["Ao vivo", "Hoje", "Amanhã", "Encerrados"]
                        .iter()
                        .zip(&abas)
                        .enumerate()
                        .map(|(i, (nome, v))| {
                            let rotulo = if v.is_empty() {
                                nome.to_string()
                            } else {
                                format!("{nome} ({})", v.len())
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
        let quais = Rc::new(abas[ev.aba].clone());
        let corpo = if ev.quando.is_none() {
            carregando()
        } else if quais.is_empty() {
            let detalhe = if ev.todos {
                "Nenhum jogo nesta aba agora."
            } else {
                "Nenhum jogo nos canais da sua lista. Desmarque “Só nos meus canais” para ver os outros."
            };
            recado("Nenhum jogo aqui", detalhe, &c)
        } else {
            let (n, _) = colunas(self.util(), LARGURA_JOGO);
            let (jogos, envio) = (Rc::clone(&ev.jogos), e.clone());
            rolagem(
                cartoes::grade(self.versao, quais.len(), n, ALTURA_JOGO, move |i| {
                    cartao_do_jogo(&jogos[quais[i] as usize], &c, &envio)
                })
                .margin(Thickness::new(MARGEM, 0.0, MARGEM, 10.0)),
            )
            .into()
        };
        let corpo = Grid::new().keyed_children([keyed(ev.aba.to_string(), corpo)]);
        pagina("Eventos", Some(filtros.into()), corpo)
    }
}
