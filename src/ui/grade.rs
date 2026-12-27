//! Guia de programação: canais nas linhas e horas nas colunas.

use super::cartoes::logo;
use super::gravacoes::{menu_de_acoes, opcoes, sinal};
use super::paginas::rolagem;
use super::tema::*;
use super::{Acao, Enviar, Janela, ao};
use crate::sistema;
use nucleo::dados::Marcado;
use nucleo::formato::guia::Programa;
use nucleo::jogos;
use std::rc::Rc;
use windows_reactor::*;

const MEIA_HORA: i64 = 1800;
const LINHA: f64 = 64.0;
const COLUNA_CANAL: f64 = 192.0;
/// Largura mínima de meia hora, para os nomes caberem.
const LARGURA_MEIA: f64 = 152.0;

/// Trechos da linha entre `de` e `ate`: início, fim e o programa, ou um buraco no guia.
fn trechos(grade: &[Programa], de: i64, ate: i64) -> Vec<(i64, i64, Option<&Programa>)> {
    let mut v = Vec::new();
    let mut onde = de;
    for p in grade.iter().filter(|p| p.1 > de && p.0 < ate) {
        let (inicio, fim) = (p.0.max(onde), p.1.min(ate));
        // Programas sobrepostos ou de poucos segundos não ganham espaço.
        if fim - inicio < 60 {
            continue;
        }
        if inicio > onde {
            v.push((onde, inicio, None));
        }
        v.push((inicio, fim, Some(p)));
        onde = fim;
    }
    if onde < ate {
        v.push((onde, ate, None));
    }
    v
}

pub fn nome_do_dia(momento: i64) -> String {
    let (dia, hoje) = (sistema::dia(momento), sistema::dia(sistema::agora()));
    match dia - hoje {
        -1 => "Ontem".into(),
        0 => "Hoje".into(),
        1 => "Amanhã".into(),
        _ => {
            let (_, m, d) = jogos::data(dia);
            let semana = ["qui", "sex", "sáb", "dom", "seg", "ter", "qua"][dia.rem_euclid(7) as usize];
            format!("{semana}, {d:02}/{m:02}")
        }
    }
}

impl Janela {
    /// Horas e linhas da grade.
    pub(super) fn grade_do_guia(&self, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let agora = sistema::agora();
        let largura_meia = |colunas: i64| (self.util() - COLUNA_CANAL) / colunas as f64;
        let base = if self.guia_inicio == 0 { agora } else { self.guia_inicio };
        let de = base.div_euclid(MEIA_HORA) * MEIA_HORA;
        let colunas = (((self.util() - COLUNA_CANAL) / LARGURA_MEIA) as i64).clamp(3, 10);
        let ate = de + colunas * MEIA_HORA;
        let por_segundo = largura_meia(colunas) / MEIA_HORA as f64;

        let seta = |g: &str, nome: &str, para: i64| {
            Button::new()
                .style(ButtonStyle::Subtle)
                .width(32.0)
                .height(32.0)
                .padding(0.0)
                .automation_name(nome)
                .on_click(ao(e, Acao::HoraDoGuia(para)))
                .content(icone(g, 12.0))
        };
        let passo = (colunas - 1) * MEIA_HORA;
        let canto = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(2.0)
            .children((
                seta(glifo::ESQUERDA, "Mais cedo", de - passo),
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .height(32.0)
                    .width(104.0)
                    .padding(0.0)
                    .automation_name("Voltar para agora")
                    .on_click(ao(e, Acao::HoraDoGuia(0)))
                    .content(texto(nome_do_dia(de), CORPO).font_weight(FontWeight::SEMI_BOLD)),
                seta(glifo::DIREITA, "Mais tarde", de + passo),
            ));
        let horas = (0..colunas).map(|i| {
            keyed(
                i.to_string(),
                texto(sistema::hora(de + i * MEIA_HORA), LEGENDA)
                    .foreground(c.fraco)
                    .margin(Thickness::new(12.0, 0.0, 0.0, 0.0))
                    .grid_column(i as i32),
            )
        });
        let cabecalho = Grid::new()
            .height(40.0)
            .margin(Thickness::new(MARGEM, 0.0, MARGEM, 0.0))
            .columns([GridLength::Pixel(COLUNA_CANAL), GridLength::STAR])
            .children((
                canto,
                Grid::new()
                    .grid_column(1)
                    .columns(vec![GridLength::STAR; colunas as usize])
                    .keyed_children(horas),
            ));

        let com_guia: Vec<u32> = self
            .canais_vistos
            .iter()
            .copied()
            .filter(|&i| {
                let g = self.guia.grade(&self.canais[i as usize].nome);
                g.iter().any(|p| p.1 > de && p.0 < ate)
            })
            .collect();
        let (canais, guia, dados, envio) = (
            Rc::clone(&self.canais),
            Rc::clone(&self.guia),
            Rc::clone(&self.dados),
            e.clone(),
        );
        let linhas = ItemsRepeater::new().virtual_source(VirtualSource::new(
            self.versao,
            com_guia.len(),
            |i| i,
            move |l| {
                let canal = &canais[com_guia[l] as usize];
                let v = trechos(guia.grade(&canal.nome), de, ate);
                let larguras: Vec<GridLength> = v.iter().map(|t| GridLength::Star((t.1 - t.0) as f64)).collect();
                let celulas = v.iter().enumerate().map(|(i, t)| {
                    let passando = t.0 <= agora && agora < t.1;
                    let celula: View = match t.2 {
                        None => Border::new().into(),
                        Some(p) => {
                            // Onde não cabe uma palavra, fica só o bloco; o nome aparece na dica.
                            let cabe = (t.1 - t.0) as f64 * por_segundo >= 72.0;
                            let nome = linha(if cabe { &p.2 } else { "" }, CORPO);
                            let horario = format!("{} – {}", sistema::hora(p.0), sistema::hora(p.1));
                            let marcado = dados.marcado(&canal.nome, p.0);
                            let mut dica = format!("{}\n{horario}", p.2);
                            if let Some(m) = marcado {
                                dica.push_str(if m.gravar { " · vai gravar" } else { " · com aviso" });
                            }
                            if !p.3.is_empty() {
                                dica.push('\n');
                                dica.push_str(&p.3);
                            }
                            let mut titulo = vec![keyed(
                                "nome",
                                if passando {
                                    nome.font_weight(FontWeight::SEMI_BOLD)
                                } else {
                                    nome
                                }
                                .grid_column(1),
                            )];
                            if let Some(m) = marcado.filter(|_| cabe) {
                                let g = icone(sinal(m), 12.0).margin(Thickness::new(0.0, 0.0, 8.0, 0.0));
                                titulo.push(keyed("sinal", g));
                            }
                            let botao = Button::new()
                                .style(if passando {
                                    ButtonStyle::Default
                                } else {
                                    ButtonStyle::Subtle
                                })
                                .margin(Thickness::new(0.0, 0.0, 4.0, 0.0))
                                .padding(Thickness::xy(12.0, 0.0))
                                .horizontal_alignment(HorizontalAlignment::Stretch)
                                .vertical_alignment(VerticalAlignment::Stretch)
                                .horizontal_content_alignment(HorizontalAlignment::Left)
                                .automation_name(format!("{}, {horario}, em {}", p.2, canal.nome))
                                .content(
                                    StackPanel::new()
                                        .vertical_alignment(VerticalAlignment::Center)
                                        .children((
                                            Grid::new()
                                                .columns([GridLength::Auto, GridLength::STAR])
                                                .keyed_children(titulo),
                                            linha(if cabe { horario.as_str() } else { "" }, LEGENDA)
                                                .foreground(c.fraco),
                                        )),
                                );
                            if p.0 > agora {
                                // O que ainda vem pode ser marcado; o resto abre o canal.
                                let m = Marcado {
                                    canal: canal.nome.clone(),
                                    nome: p.2.clone(),
                                    inicio: p.0,
                                    fim: p.1,
                                    gravar: false,
                                    serie: Vec::new(),
                                };
                                let segue = Some(dados.segue(&canal.nome, &p.2));
                                botao
                                    .menu(menu_de_acoes(opcoes(&m, marcado, segue), &envio))
                                    .tooltip(dica)
                            } else {
                                botao
                                    .on_click(ao(&envio, Acao::Assistir(canal.nome.clone())))
                                    .tooltip(dica)
                            }
                        }
                    };
                    keyed(i.to_string(), Grid::new().grid_column(i as i32).children((celula,)))
                });
                Grid::new()
                    .height(LINHA - 4.0)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
                    .columns([GridLength::Pixel(COLUNA_CANAL), GridLength::STAR])
                    .children((
                        Grid::new()
                            .column_spacing(12.0)
                            .columns([GridLength::Auto, GridLength::STAR])
                            .children((
                                logo(&canal.logo, &canal.nome, 32.0),
                                linha(&canal.nome, CORPO)
                                    .grid_column(1)
                                    .margin(Thickness::new(0.0, 0.0, 8.0, 0.0)),
                            )),
                        Grid::new().grid_column(1).columns(larguras).keyed_children(celulas),
                    ))
            },
        ));
        let mut camadas = vec![
            keyed("cabecalho", cabecalho),
            keyed(
                "linhas",
                Grid::new()
                    .grid_row(1)
                    .children((rolagem(linhas.margin(Thickness::new(MARGEM, 0.0, MARGEM, 12.0))),)),
            ),
        ];
        if (de..ate).contains(&agora) {
            // Do ponto, no cabeçalho, até o fim da página. Fica atrás das linhas, para não cortar os nomes.
            camadas.insert(
                0,
                keyed(
                    "agora",
                    Grid::new()
                        .grid_row_span(2)
                        .is_hit_test_visible(false)
                        .margin(Thickness::new(MARGEM, 0.0, MARGEM, 0.0))
                        .columns([
                            GridLength::Pixel(COLUNA_CANAL + (agora - de) as f64 * por_segundo - 4.0),
                            GridLength::Pixel(8.0),
                            GridLength::STAR,
                        ])
                        .children((
                            ponto(c.vivo)
                                .grid_column(1)
                                .margin(Thickness::new(0.0, 32.0, 0.0, 0.0))
                                .vertical_alignment(VerticalAlignment::Top),
                            Border::new()
                                .grid_column(1)
                                .width(2.0)
                                .margin(Thickness::new(0.0, 40.0, 0.0, 0.0))
                                .background(c.vivo),
                        )),
                ),
            );
        }
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .keyed_children(camadas)
            .into()
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn linha_sem_furos() {
        let p = |a, b| Programa(a, b, String::new(), String::new());
        let g = [p(0, 1000), p(900, 2000), p(3000, 9000)];
        let v = trechos(&g, 500, 5000);
        let tempos: Vec<(i64, i64, bool)> = v.iter().map(|t| (t.0, t.1, t.2.is_some())).collect();
        assert_eq!(
            tempos,
            [
                (500, 1000, true),
                (1000, 2000, true),
                (2000, 3000, false),
                (3000, 5000, true)
            ]
        );
        assert_eq!(trechos(&[], 0, 10).len(), 1);
    }
}
