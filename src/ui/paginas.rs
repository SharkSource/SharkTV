//! Início, Ao vivo, Filmes, Séries, Rádios, Favoritos, Busca e a página do título.

use super::cartoes::{self, ALTURA_CANAL, Capa, Fileira, nome_tipo};
use super::tema::*;
use super::{Acao, Artista, Detalhe, Enviar, Janela, Message, NOTAS, ORDENS, Pagina, Secao, ao, periodos};
use crate::sistema;
use nucleo::biblioteca::{Conteudo, Titulo};
use nucleo::dados::{Favorito, Grupo};
use nucleo::formato::acervo::{Destaque, TipoTitulo, marca};
use nucleo::formato::normalizar;
use nucleo::notas::{Falta, codificar};
use std::rc::Rc;
use std::sync::Arc;
use windows_reactor::*;

/// Cartões por fileira da página inicial, no máximo.
const MAXIMO_FILEIRA: usize = 40;

pub fn rolagem(c: impl Into<View>) -> ScrollView {
    ScrollView::new()
        .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
        .content(c)
}

fn margem() -> Thickness {
    Thickness::new(MARGEM, 20.0, MARGEM, 24.0)
}

/// Cabeçalho fixo com o conteúdo rolando embaixo.
pub fn pagina(nome: &str, filtros: Option<View>, corpo: impl Into<View>) -> View {
    pagina_com(titulo(nome).into(), filtros, corpo)
}

fn pagina_com(cabecalho: View, filtros: Option<View>, corpo: impl Into<View>) -> View {
    Grid::new()
        .rows([GridLength::Auto, GridLength::STAR])
        .children((
            StackPanel::new()
                .spacing(16.0)
                .margin(Thickness::new(MARGEM, 20.0, MARGEM, 16.0))
                .keyed_children(
                    [Some(keyed("titulo", cabecalho)), filtros.map(|f| keyed("filtros", f))]
                        .into_iter()
                        .flatten(),
                ),
            Grid::new().grid_row(1).children((corpo.into(),)),
        ))
        .into()
}

/// Recado no meio da página.
pub fn recado(t: &str, detalhe: &str, c: &Cores) -> View {
    StackPanel::new()
        .spacing(8.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .max_width(460.0)
        .children((
            texto(t, SUBTITULO)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center),
            texto(detalhe, CORPO)
                .foreground(c.fraco)
                .text_wrapping(TextWrapping::Wrap)
                .text_alignment(TextAlignment::Center),
        ))
        .into()
}

pub fn carregando() -> View {
    ProgressRing::new()
        .is_active(true)
        .width(40.0)
        .height(40.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .automation_name("Carregando listas")
        .into()
}

pub fn capa_de(t: &Titulo) -> Capa {
    Capa {
        tipo: t.tipo,
        nome: t.nome.to_string(),
        ano: t.ano.to_string(),
        imagem: t.capa.as_deref().map(str::to_string),
        detalhe: String::new(),
        progresso: None,
    }
}

fn capa_do_destaque(d: &Destaque) -> Capa {
    Capa {
        tipo: d.tipo,
        nome: d.titulo.clone(),
        ano: d.ano.clone(),
        imagem: d.capa.clone(),
        detalhe: String::new(),
        progresso: None,
    }
}

fn capa_favorita(f: &Favorito) -> Option<Capa> {
    let Grupo::Titulo(tipo) = f.grupo else { return None };
    Some(Capa {
        tipo,
        nome: f.nome.clone(),
        ano: f.ano.clone(),
        imagem: f.capa.clone(),
        detalhe: String::new(),
        progresso: None,
    })
}

/// Campo com a escolha atual; as opções abrem para baixo dele. O ComboBox do WinUI abre por cima do
/// que está em volta e o menu de um Button, para cima; o de uma barra de menus é o que abre embaixo.
/// As opções que passam de `cabem` ficam em "Mais".
pub fn combo(
    nome: &str,
    (largura, altura): (f64, f64),
    opcoes: Vec<String>,
    atual: usize,
    cabem: usize,
    e: &Enviar,
    acao: impl Fn(usize) -> Acao + 'static,
) -> View {
    let total = opcoes.len();
    let escolhida = opcoes.get(atual).cloned().unwrap_or_default();
    let mut itens: Vec<MenuItem> = opcoes
        .into_iter()
        .enumerate()
        .map(|(i, o)| MenuItem::item(i, marcada(&o, i == atual)))
        .collect();
    if total > cabem + 1 {
        let resto = itens.split_off(cabem);
        itens.push(MenuItem::separator("linha"));
        itens.push(MenuItem::submenu("mais", marcada("Mais", atual >= cabem), resto));
    }
    Grid::new()
        .width(largura)
        .height(altura)
        .horizontal_alignment(HorizontalAlignment::Left)
        .children((
            cartao().corner_radius(4.0),
            linha(escolhida.as_str(), CORPO)
                .margin(Thickness::new(12.0, 0.0, 32.0, 0.0))
                .vertical_alignment(VerticalAlignment::Center),
            icone(glifo::ABAIXO, 12.0)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .margin(Thickness::new(0.0, 0.0, 12.0, 0.0)),
            MenuBar::new().height(altura).items((MenuBarItem::new()
                // Sem título, o componente escreve "Item"; o texto do campo é o de baixo.
                .title("\u{2003}")
                .width(largura)
                .height(altura)
                .margin(0.0)
                .automation_name(format!("{nome}: {escolhida}"))
                .menu(Menu::new(
                    itens,
                    e.callback(move |k: Key| {
                        let i = (0..total).find(|&i| Key::from(i) == k).unwrap_or(0);
                        Message::Acao(acao(i))
                    }),
                )),)),
        ))
        .into()
}

/// Onde cada favorito está na lista; os que saíram dela ficam de fora.
fn posicoes(v: &[&Favorito], onde: impl Fn(&str) -> Option<usize>) -> Rc<Vec<u32>> {
    Rc::new(v.iter().filter_map(|f| onde(&f.nome).map(|i| i as u32)).collect())
}

/// `1,2 mi`, `35 mil` ou `980`.
fn votos(n: u32) -> String {
    match n {
        1_000_000.. => format!("{:.1} mi", f64::from(n) / 1e6).replace('.', ","),
        10_000.. => format!("{} mil", n / 1000),
        1000.. => format!("{:.1} mil", f64::from(n) / 1e3).replace('.', ","),
        _ => n.to_string(),
    }
}

/// `1h 58min`; vazio quando não se sabe.
fn em_horas(minutos: u16) -> String {
    match (minutos / 60, minutos % 60) {
        (0, 0) => String::new(),
        (0, m) => format!("{m}min"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}min"),
    }
}

/// `12.301`.
pub fn milhar(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{}.{:03}", milhar(n / 1000), n % 1000)
    }
}

fn nota(n: u8) -> String {
    format!("{},{}", n / 10, n % 10)
}

impl Janela {
    /// Largura do conteúdo, descontadas a lateral e as margens.
    pub(super) fn util(&self) -> f64 {
        (self.largura - LATERAL - MARGEM * 2.0 - 1.0).max(300.0)
    }

    /// Opções que cabem em um menu aberto debaixo dos filtros.
    fn cabem(&self) -> usize {
        (((self.altura - 270.0) / 36.0) as usize).clamp(6, 14)
    }

    pub(super) fn corpo(&self, e: &Enviar) -> View {
        match &self.pagina {
            Pagina::Inicio => self.inicio(e),
            Pagina::Continuar => self.fileira_inteira("Continuar assistindo", self.continuar(), e),
            Pagina::ParaVoce => self.fileira_inteira("Para você", self.para_voce.clone(), e),
            Pagina::Destaque(i) => match self.destaques.get(*i) {
                Some((nome, itens)) => self.fileira_inteira(nome, itens.iter().map(capa_do_destaque).collect(), e),
                None => self.vazia("Início"),
            },
            Pagina::Vivo => self.vivo(e),
            Pagina::Filmes | Pagina::Series => self.titulos_em_grade(e),
            Pagina::Eventos => self.pagina_de_eventos(e),
            Pagina::Radios => self.radios_em_grade(e),
            Pagina::Favoritos => self.favoritos(e),
            Pagina::Busca => self.resultados(e),
            Pagina::Ajustes => self.ajustes(e),
        }
    }

    fn vazia(&self, nome: &str) -> View {
        if self.carregando {
            return carregando();
        }
        let c = cores(self.esquema);
        if self.dados.listas.is_empty() {
            recado("Nenhuma lista", "Adicione uma lista em Ajustes para começar.", &c)
        } else {
            recado(
                &format!("Nada em {nome}"),
                "As suas listas não trazem este tipo de conteúdo.",
                &c,
            )
        }
    }

    fn fileira_de_capas(&self, chave: &str, nome: &str, tudo: Option<Acao>, itens: &[Capa], e: &Enviar) -> KeyedView {
        let (n, l) = cartoes::colunas_capa(self.util());
        let c = cores(self.esquema);
        Fileira {
            chave,
            titulo: nome,
            ver_tudo: tudo,
            total: itens.len(),
            por_vez: n,
            inicio: self.viradas.get(chave).copied().unwrap_or(0),
            altura: cartoes::altura_capa(l),
        }
        .montar(e, |i| cartoes::capa(&itens[i], &self.dados, &self.fichas, &c, e))
    }

    fn inicio(&self, e: &Enviar) -> View {
        if self.dados.listas.is_empty() {
            return rolagem(self.boas_vindas(e)).into();
        }
        let c = cores(self.esquema);
        let mut v: Vec<KeyedView> = Vec::new();
        v.extend(self.destaque(&c, e));
        let continuar = self.continuar();
        if !continuar.is_empty() {
            v.push(self.fileira_de_capas(
                "continuar",
                "Continuar assistindo",
                Some(Acao::Ir(Pagina::Continuar)),
                &continuar,
                e,
            ));
        }
        if !self.para_voce.is_empty() {
            v.push(self.fileira_de_capas(
                "voce",
                "Para você",
                Some(Acao::Ir(Pagina::ParaVoce)),
                &self.para_voce,
                e,
            ));
        }
        if !self.canais.is_empty() {
            // Primeiro o último canal visto e os favoritos, depois a ordem da lista.
            let ultimo = self.dados.ultimo_canal.as_deref();
            let mut ordem: Vec<usize> = (0..self.canais.len()).collect();
            ordem.sort_by_key(|&i| {
                let nome = &self.canais[i].nome;
                (
                    Some(nome.as_str()) != ultimo,
                    !self.dados.eh_favorito(Grupo::Canal, nome),
                )
            });
            ordem.truncate(MAXIMO_FILEIRA);
            let n = cartoes::colunas_canal(self.util());
            v.push(
                Fileira {
                    chave: "vivo",
                    titulo: "Ao vivo agora",
                    ver_tudo: Some(Acao::Ir(Pagina::Vivo)),
                    total: ordem.len(),
                    por_vez: n,
                    inicio: self.viradas.get("vivo").copied().unwrap_or(0),
                    altura: ALTURA_CANAL,
                }
                .montar(e, |i| {
                    cartoes::canal(&self.canais[ordem[i]], &self.guia, &self.dados, &c, e)
                }),
            );
        }
        let favoritos: Vec<Capa> = self.dados.favoritos.iter().rev().filter_map(capa_favorita).collect();
        if !favoritos.is_empty() {
            v.push(self.fileira_de_capas(
                "favoritos",
                "Meus favoritos",
                Some(Acao::Ir(Pagina::Favoritos)),
                &favoritos,
                e,
            ));
        }
        for (i, (nome, itens)) in self.destaques.iter().enumerate() {
            let itens: Vec<Capa> = itens.iter().take(MAXIMO_FILEIRA).map(capa_do_destaque).collect();
            v.push(self.fileira_de_capas(
                &format!("destaque{i}"),
                nome,
                Some(Acao::Ir(Pagina::Destaque(i))),
                &itens,
                e,
            ));
        }
        if self.destaques.is_empty() {
            for (chave, nome, p, serie) in [
                ("filmes", "Filmes", Pagina::Filmes, false),
                ("series", "Séries", Pagina::Series, true),
            ] {
                let itens: Vec<Capa> = self
                    .titulos
                    .iter()
                    .filter(|t| t.tipo.eh_serie() == serie)
                    .take(MAXIMO_FILEIRA)
                    .map(capa_de)
                    .collect();
                if !itens.is_empty() {
                    v.push(self.fileira_de_capas(chave, nome, Some(Acao::Ir(p)), &itens, e));
                }
            }
        }
        if v.is_empty() {
            return self.vazia("Início");
        }
        rolagem(StackPanel::new().spacing(24.0).margin(margem()).keyed_children(v)).into()
    }

    /// Um título em alta em tamanho grande; as setas passam pelos primeiros da fileira.
    fn destaque(&self, c: &Cores, e: &Enviar) -> Option<KeyedView> {
        let (fila, itens) = self.destaques.first()?;
        let itens: Vec<&Destaque> = itens
            .iter()
            .filter(|d| d.capa.is_some())
            .filter(|d| {
                let chave = (d.tipo.eh_serie(), d.titulo.as_str());
                self.titulos.is_empty() || self.titulos.iter().any(|t| t.chave() == chave)
            })
            .take(5)
            .collect();
        let i = self
            .viradas
            .get("topo")
            .copied()
            .unwrap_or(0)
            .min(itens.len().checked_sub(1)?);
        let d = itens[i];
        let extra = self.detalhes.de(d.tipo, &d.titulo);
        let ano = if d.ano.is_empty() && extra.ano > 0 {
            extra.ano.to_string()
        } else {
            d.ano.clone()
        };
        let nome = d.titulo.strip_suffix(&format!(" ({ano})")).unwrap_or(&d.titulo);
        let info = [
            nome_tipo(d.tipo).to_string(),
            ano,
            self.fichas.generos(d.tipo, &d.titulo).unwrap_or_default(),
            extra.classificacao().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let mut textos = vec![
            keyed("fila", texto(fila, CORPO).foreground(c.fraco)),
            keyed(
                "nome",
                texto(nome, 32.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .max_lines(2)
                    .text_wrapping(TextWrapping::Wrap)
                    .text_trimming(TextTrimming::CharacterEllipsis),
            ),
            keyed("info", linha(info, CORPO).foreground(c.fraco)),
        ];
        if extra.nota > 0 {
            textos.push(keyed(
                "nota",
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        icone(glifo::ESTRELA, 14.0).foreground(ThemeBrush::Accent),
                        texto(nota(extra.nota), CORPO).font_weight(FontWeight::SEMI_BOLD),
                        texto("no TMDB", CORPO).foreground(c.fraco),
                    )),
            ));
        }
        textos.push(keyed(
            "botoes",
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .margin(Thickness::new(0.0, 12.0, 0.0, 0.0))
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .height(36.0)
                        .automation_name(format!("Assistir {nome}"))
                        .on_click(ao(e, Acao::Continuar(d.tipo, d.titulo.clone())))
                        .content(rotulado(glifo::TOCAR, "Assistir")),
                    Button::new()
                        .height(36.0)
                        .automation_name(format!("Detalhes de {nome}"))
                        .on_click(ao(e, Acao::Abrir(d.tipo, d.titulo.clone())))
                        .content("Detalhes"),
                )),
        ));
        let total = itens.len();
        let seta = |g: &str, dica: &str, para: usize| botao_icone(g, dica, ao(e, Acao::Virar("topo".into(), para)));
        let passar = StackPanel::new()
            .grid_column(2)
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .vertical_alignment(VerticalAlignment::Bottom)
            .children((
                seta(glifo::ESQUERDA, "Destaque anterior", (i + total - 1) % total),
                texto(format!("{} de {total}", i + 1), LEGENDA).foreground(c.fraco),
                seta(glifo::DIREITA, "Próximo destaque", (i + 1) % total),
            ));
        Some(keyed(
            "topo",
            cartao().padding(16.0).content(
                Grid::new()
                    .column_spacing(32.0)
                    .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .children((
                        // Cada pôster é um elemento novo, para o anterior não ficar à vista enquanto carrega.
                        Grid::new()
                            .keyed_children([keyed(d.titulo.as_str(), cartoes::capa_grande(&d.capa, nome, 176.0))]),
                        StackPanel::new()
                            .grid_column(1)
                            .spacing(8.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .keyed_children(textos),
                        passar,
                    )),
            ),
        ))
    }

    fn continuar(&self) -> Vec<Capa> {
        self.dados
            .continuar
            .iter()
            .map(|p| Capa {
                tipo: p.tipo,
                nome: p.titulo.clone(),
                ano: p.ano.clone(),
                imagem: p.capa.clone(),
                detalhe: p.episodio.map(|(t, n)| format!("T{t}:E{n}")).unwrap_or_default(),
                progresso: Some(f64::from(p.segundos) / f64::from(p.duracao.max(1))),
            })
            .collect()
    }

    /// Uma fileira do Início inteira, aberta por "Ver mais".
    fn fileira_inteira(&self, nome: &str, itens: Vec<Capa>, e: &Enviar) -> View {
        if itens.is_empty() {
            return self.vazia(nome);
        }
        pagina(nome, None, self.grade_de_capas(itens, e))
    }

    fn grade_de_capas(&self, itens: Vec<Capa>, e: &Enviar) -> View {
        let (n, l) = cartoes::colunas_capa(self.util());
        let c = cores(self.esquema);
        let (fichas, dados, e) = (Arc::clone(&self.fichas), Rc::clone(&self.dados), e.clone());
        rolagem(
            cartoes::grade(self.versao, itens.len(), n, cartoes::altura_capa(l), move |i| {
                cartoes::capa(&itens[i], &dados, &fichas, &c, &e)
            })
            .margin(Thickness::new(MARGEM, 0.0, MARGEM, 12.0)),
        )
        .into()
    }

    fn vivo(&self, e: &Enviar) -> View {
        if self.canais.is_empty() {
            return self.vazia("Ao vivo");
        }
        let opcoes = std::iter::once("Todas as categorias".to_string())
            .chain(self.categorias.iter().cloned())
            .collect();
        let atual = self
            .categorias
            .iter()
            .position(|c| *c == self.categoria)
            .map_or(0, |i| i + 1);
        let nomes = self.categorias.clone();
        let filtro = combo("Categoria", (240.0, 32.0), opcoes, atual, self.cabem(), e, move |i| {
            Acao::Categoria(i.checked_sub(1).map(|i| nomes[i].clone()).unwrap_or_default())
        });
        // Sem guia nesta lista, a aba dele não existe.
        let aba = if self.aba_vivo == 1 && self.guia.vazio() {
            0
        } else {
            self.aba_vivo
        };
        let gravando = self.gravacoes.len();
        let mut abas = vec![("Canais".to_string(), 0)];
        if !self.guia.vazio() {
            abas.push(("Guia de programação".into(), 1));
        }
        abas.push((
            if gravando > 0 {
                format!("Gravações ({gravando} agora)")
            } else {
                "Gravações".into()
            },
            2,
        ));
        let abas = pilulas(
            abas.into_iter()
                .map(|(nome, i)| (nome, i == aba, ao(e, Acao::AbaVivo(i))))
                .collect(),
        );
        if aba == 2 {
            return self.pagina_de_gravacoes(abas.into(), e);
        }
        let filtros = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(16.0)
            .children((abas, filtro));
        let (chave, corpo) = if aba == 1 {
            ("guia", self.grade_do_guia(e))
        } else {
            ("canais", self.grade_canais(Rc::clone(&self.canais_vistos), e))
        };
        pagina(
            "Ao vivo",
            Some(filtros.into()),
            Grid::new().keyed_children([keyed(chave, corpo)]),
        )
    }

    fn grade_canais(&self, quais: Rc<Vec<u32>>, e: &Enviar) -> View {
        let n = cartoes::colunas_canal(self.util());
        let (canais, guia, dados, e) = (
            Rc::clone(&self.canais),
            Rc::clone(&self.guia),
            Rc::clone(&self.dados),
            e.clone(),
        );
        let c = cores(self.esquema);
        rolagem(
            cartoes::grade(self.versao, quais.len(), n, ALTURA_CANAL, move |i| {
                cartoes::canal(&canais[quais[i] as usize], &guia, &dados, &c, &e)
            })
            .margin(Thickness::new(MARGEM, 0.0, MARGEM, 12.0)),
        )
        .into()
    }

    fn grade_titulos(&self, quais: Rc<Vec<u32>>, e: &Enviar) -> View {
        let (n, l) = cartoes::colunas_capa(self.util());
        let (titulos, fichas, dados, e) = (
            Rc::clone(&self.titulos),
            Arc::clone(&self.fichas),
            Rc::clone(&self.dados),
            e.clone(),
        );
        let c = cores(self.esquema);
        rolagem(
            cartoes::grade(self.versao, quais.len(), n, cartoes::altura_capa(l), move |i| {
                cartoes::capa(&capa_de(&titulos[quais[i] as usize]), &dados, &fichas, &c, &e)
            })
            .margin(Thickness::new(MARGEM, 0.0, MARGEM, 12.0)),
        )
        .into()
    }

    fn titulos_em_grade(&self, e: &Enviar) -> View {
        let series = self.pagina == Pagina::Series;
        let nome = if series { "Séries" } else { "Filmes" };
        if !self.titulos.iter().any(|t| t.tipo.eh_serie() == series) {
            return self.vazia(nome);
        }
        // As categorias dependem da lista: só aparecem as que têm algum título.
        let mut tem = self
            .titulos
            .iter()
            .filter(|t| t.tipo.eh_serie() == series)
            .fold(0, |m, t| m | t.marcas | self.detalhes.de(t.tipo, &t.nome).marcas);
        if !series {
            tem &= marca::ANIME | marca::INFANTIL;
        }
        let mut linhas: Vec<KeyedView> = Vec::new();
        if tem != 0 {
            let opcoes = [
                (if series { "Todas" } else { "Todos" }, Secao::Todas, u8::MAX),
                (
                    if series { "Outras séries" } else { "Outros filmes" },
                    Secao::Comuns,
                    u8::MAX,
                ),
                ("Animes", Secao::Animes, marca::ANIME),
                ("Doramas", Secao::Doramas, marca::DORAMA),
                ("Novelas", Secao::Novelas, marca::NOVELA),
                ("Infantil", Secao::Infantil, marca::INFANTIL),
            ];
            linhas.push(keyed(
                "secoes",
                pilulas(
                    opcoes
                        .into_iter()
                        .filter(|o| tem & o.2 != 0)
                        .map(|(n, s, _)| (n.to_string(), self.secao == s, ao(e, Acao::Secao(s))))
                        .collect(),
                ),
            ));
        }
        let mut combos: Vec<KeyedView> = Vec::new();
        if !self.generos.is_empty() {
            // Os mais comuns à vista, em ordem alfabética, e os outros em "Mais".
            let mut nomes: Vec<&(String, usize)> = self.generos.iter().collect();
            nomes.sort_by_key(|g| std::cmp::Reverse(g.1));
            let corte = (self.cabem() - 1).min(nomes.len());
            nomes[..corte].sort_by_cached_key(|g| normalizar(&g.0));
            nomes[corte..].sort_by_cached_key(|g| normalizar(&g.0));
            let nomes: Vec<String> = nomes.into_iter().map(|g| g.0.clone()).collect();
            let opcoes = std::iter::once("Todos os gêneros".to_string())
                .chain(nomes.iter().cloned())
                .collect();
            let atual = nomes.iter().position(|g| *g == self.genero).map_or(0, |i| i + 1);
            combos.push(keyed(
                "genero",
                combo("Gênero", (184.0, 32.0), opcoes, atual, self.cabem(), e, move |i| {
                    Acao::Genero(i.checked_sub(1).map(|i| nomes[i].clone()).unwrap_or_default())
                }),
            ));
        }
        if !self.detalhes.vazio() {
            let anos = periodos().into_iter().map(|p| p.0).collect();
            combos.push(keyed(
                "ano",
                combo("Ano", (152.0, 32.0), anos, self.periodo, self.cabem(), e, Acao::Periodo),
            ));
            let notas = NOTAS
                .iter()
                .map(|n| {
                    if *n == 0 {
                        "Qualquer nota".to_string()
                    } else {
                        format!("Nota {} ou mais", n / 10)
                    }
                })
                .collect();
            combos.push(keyed(
                "nota",
                combo("Nota", (152.0, 32.0), notas, self.nota, self.cabem(), e, Acao::Nota),
            ));
        }
        if !self.detalhes.vazio() {
            let ordens = ORDENS.map(String::from).to_vec();
            combos.push(keyed(
                "ordem",
                combo("Ordem", (184.0, 32.0), ordens, self.ordem, self.cabem(), e, Acao::Ordem),
            ));
        }
        if !combos.is_empty() {
            linhas.push(keyed(
                "combos",
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .keyed_children(combos),
            ));
        }
        let cabecalho = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(12.0)
            .children((
                titulo(nome),
                texto(format!("{} títulos", milhar(self.titulos_vistos.len())), CORPO)
                    .foreground(cores(self.esquema).fraco)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 4.0)),
            ));
        let filtros = (!linhas.is_empty()).then(|| StackPanel::new().spacing(12.0).keyed_children(linhas).into());
        if self.titulos_vistos.is_empty() {
            let c = cores(self.esquema);
            return pagina_com(
                cabecalho.into(),
                filtros,
                recado("Nenhum título", "Nada combina com estes filtros.", &c),
            );
        }
        pagina_com(
            cabecalho.into(),
            filtros,
            self.grade_titulos(Rc::clone(&self.titulos_vistos), e),
        )
    }

    fn grade_radios(&self, quais: Rc<Vec<u32>>, e: &Enviar) -> View {
        let n = cartoes::colunas_canal(self.util());
        let (radios, dados, e) = (Rc::clone(&self.radios), Rc::clone(&self.dados), e.clone());
        let c = cores(self.esquema);
        rolagem(
            cartoes::grade(self.versao, quais.len(), n, ALTURA_CANAL, move |i| {
                cartoes::radio(&radios[quais[i] as usize], &dados, &c, &e)
            })
            .margin(Thickness::new(MARGEM, 0.0, MARGEM, 12.0)),
        )
        .into()
    }

    fn radios_em_grade(&self, e: &Enviar) -> View {
        if self.radios.is_empty() {
            return self.vazia("Rádios");
        }
        let quais = Rc::new((0..self.radios.len() as u32).collect());
        pagina("Rádios", None, self.grade_radios(quais, e))
    }

    fn favoritos(&self, e: &Enviar) -> View {
        let conta = |f: &dyn Fn(Grupo) -> bool| self.dados.favoritos.iter().filter(|x| f(x.grupo)).count();
        let filme = |g| g == Grupo::Titulo(TipoTitulo::Filme);
        let serie = |g| matches!(g, Grupo::Titulo(t) if t.eh_serie());
        let abas = [
            ("Canais", conta(&|g| g == Grupo::Canal)),
            ("Filmes", conta(&filme)),
            ("Séries", conta(&serie)),
            ("Rádios", conta(&|g| g == Grupo::Radio)),
        ];
        let c = cores(self.esquema);
        let filtros = pilulas(
            abas.iter()
                .enumerate()
                .map(|(i, (nome, n))| {
                    let rotulo = if *n > 0 {
                        format!("{nome} ({n})")
                    } else {
                        nome.to_string()
                    };
                    (rotulo, self.aba == i, ao(e, Acao::Aba(i)))
                })
                .collect(),
        );
        let ferramentas = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(12.0)
            .children((
                TextBox::new()
                    .width(260.0)
                    .automation_name("Procurar nos favoritos")
                    .placeholder_text("Procurar nos favoritos")
                    .text(&self.filtro_favoritos)
                    .on_text_changed(e.callback(|t: Rc<str>| Message::Acao(Acao::FiltroFavoritos(t.to_string())))),
                combo(
                    "Ordem",
                    (200.0, 32.0),
                    ["Mais recentes", "Nome, de A a Z", "Ano, do mais novo"]
                        .map(String::from)
                        .to_vec(),
                    self.ordem_favoritos,
                    self.cabem(),
                    e,
                    Acao::OrdemFavoritos,
                ),
            ));
        let filtros = StackPanel::new().spacing(12.0).children((filtros, ferramentas));
        let grupo_da_aba: &dyn Fn(Grupo) -> bool = match self.aba {
            0 => &|g| g == Grupo::Canal,
            1 => &filme,
            2 => &serie,
            _ => &|g| g == Grupo::Radio,
        };
        let vistos = self.favoritos_da_aba(grupo_da_aba);
        let corpo = if abas[self.aba].1 == 0 {
            recado(
                "Nenhum favorito aqui",
                "Use o coração no canto de um canal, filme, série ou rádio para guardá-lo nesta página.",
                &c,
            )
        } else if vistos.is_empty() {
            recado("Nada encontrado", "Nenhum favorito desta aba tem esse nome.", &c)
        } else {
            match self.aba {
                0 => self.grade_canais(posicoes(&vistos, |n| self.canais.iter().position(|c| c.nome == n)), e),
                3 => self.grade_radios(posicoes(&vistos, |n| self.radios.iter().position(|r| r.nome == n)), e),
                _ => self.grade_de_capas(vistos.into_iter().filter_map(capa_favorita).collect(), e),
            }
        };
        // A chave dá a cada aba a sua rolagem.
        let corpo = Grid::new().keyed_children([keyed(self.aba.to_string(), corpo)]);
        pagina("Favoritos", Some(filtros.into()), corpo)
    }

    /// Favoritos com o nome procurado, na ordem escolhida.
    fn favoritos_da_aba(&self, quer: impl Fn(Grupo) -> bool) -> Vec<&Favorito> {
        let q = normalizar(&self.filtro_favoritos);
        let mut v: Vec<&Favorito> = self
            .dados
            .favoritos
            .iter()
            .rev()
            .filter(|f| quer(f.grupo) && (q.is_empty() || normalizar(&f.nome).contains(&q)))
            .collect();
        let ano = |f: &Favorito| {
            let tipo = match f.grupo {
                Grupo::Titulo(t) => t,
                _ => TipoTitulo::Filme,
            };
            f.ano.parse().unwrap_or(self.detalhes.de(tipo, &f.nome).ano)
        };
        match self.ordem_favoritos {
            1 => v.sort_by_cached_key(|f| normalizar(&f.nome)),
            2 => v.sort_by_cached_key(|f| std::cmp::Reverse(ano(f))),
            _ => {}
        }
        v
    }

    fn resultados(&self, e: &Enviar) -> View {
        let r = &self.achados;
        let c = cores(self.esquema);
        if r.canais.is_empty() && r.titulos.is_empty() && r.radios.is_empty() {
            return recado(
                &format!("Nada encontrado para “{}”", self.busca.trim()),
                "Confira a escrita ou tente uma parte do nome.",
                &c,
            );
        }
        let util = self.util();
        let mut v = Vec::new();
        let n = cartoes::colunas_canal(util);
        let mut quadros = |chave: &'static str, nome: &'static str, total, item: &dyn Fn(usize) -> View| {
            if total > 0 {
                v.push(
                    Fileira {
                        chave,
                        titulo: nome,
                        ver_tudo: None,
                        total,
                        por_vez: n,
                        inicio: self.viradas.get(chave).copied().unwrap_or(0),
                        altura: ALTURA_CANAL,
                    }
                    .montar(e, item),
                );
            }
        };
        quadros("achados-canais", "Canais", r.canais.len(), &|i| {
            cartoes::canal(&self.canais[r.canais[i] as usize], &self.guia, &self.dados, &c, e)
        });
        quadros("achados-radios", "Rádios", r.radios.len(), &|i| {
            cartoes::radio(&self.radios[r.radios[i] as usize], &self.dados, &c, e)
        });
        for (chave, nome, serie) in [("achados-filmes", "Filmes", false), ("achados-series", "Séries", true)] {
            let itens: Vec<Capa> = r
                .titulos
                .iter()
                .map(|&i| &self.titulos[i as usize])
                .filter(|t| t.tipo.eh_serie() == serie)
                .map(capa_de)
                .collect();
            if !itens.is_empty() {
                v.push(self.fileira_de_capas(chave, nome, None, &itens, e));
            }
        }
        pagina(
            &format!("Resultados para “{}”", self.busca.trim()),
            None,
            rolagem(
                StackPanel::new()
                    .spacing(24.0)
                    .margin(Thickness::new(MARGEM, 0.0, MARGEM, 24.0))
                    .keyed_children(v),
            ),
        )
    }

    pub(super) fn pagina_do_titulo(&self, d: &Detalhe, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let grupo = Grupo::Titulo(d.capa.tipo);
        let imagem = d
            .capa
            .imagem
            .clone()
            .or_else(|| self.fichas.capa(d.capa.tipo, &d.capa.nome));
        let favorito = self.dados.eh_favorito(grupo, &d.capa.nome);
        let parou = self.dados.progresso(d.capa.tipo, &d.capa.nome);
        let extra = self.detalhes.de(d.capa.tipo, &d.capa.nome);
        let ano = if d.capa.ano.is_empty() && extra.ano > 0 {
            extra.ano.to_string()
        } else {
            d.capa.ano.clone()
        };
        let ano = if ano.is_empty() { d.info.ano.clone() } else { ano };
        let linha_info = [
            nome_tipo(d.capa.tipo).to_string(),
            ano,
            em_horas(d.info.duracao),
            self.fichas
                .generos(d.capa.tipo, &d.capa.nome)
                .unwrap_or_else(|| d.info.generos.clone()),
            extra.pais().unwrap_or_default().to_string(),
            extra
                .classificacao()
                .map(|c| format!("Classificação: {c}"))
                .unwrap_or_default(),
            match (d.info.autoria.as_str(), d.capa.tipo.eh_serie()) {
                ("", _) => String::new(),
                (nomes, false) => format!("Direção: {nomes}"),
                (nomes, true) => format!("Criação: {nomes}"),
            },
        ]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");

        let mut botoes: Vec<KeyedView> = Vec::new();
        if matches!(d.conteudo, Some(Ok(_))) {
            let (episodio, continuar) = self.proximo_episodio();
            let rotulo = match (episodio, continuar) {
                (Some((t, n)), true) => format!("Continuar T{t}:E{n}"),
                (Some((t, n)), false) => format!("Assistir T{t}:E{n}"),
                (None, true) => {
                    format!(
                        "Continuar de {}",
                        super::duracao(i64::from(parou.map_or(0, |p| p.segundos)))
                    )
                }
                (None, false) => "Assistir".to_string(),
            };
            let rotulo = if self.addons.esperando() {
                "Procurando vídeos…".to_string()
            } else {
                rotulo
            };
            let acao = Acao::TocarTitulo(episodio, continuar);
            botoes.push(keyed(
                "assistir",
                Button::new()
                    .style(ButtonStyle::Accent)
                    .height(36.0)
                    .automation_name(&rotulo)
                    .on_click(ao(e, acao))
                    .content(rotulado(glifo::TOCAR, rotulo)),
            ));
            if parou.is_some_and(|p| p.episodio.is_none()) {
                botoes.push(keyed(
                    "inicio",
                    Button::new()
                        .height(36.0)
                        .on_click(ao(e, Acao::TocarTitulo(None, false)))
                        .content("Do início"),
                ));
            }
        }
        botoes.push(keyed(
            "favorito",
            Button::new()
                .automation_name(if favorito { "Remover dos favoritos" } else { "Favoritar" })
                .height(36.0)
                .on_click(ao(
                    e,
                    Acao::Favoritar(Favorito {
                        grupo,
                        nome: d.capa.nome.clone(),
                        ano: d.capa.ano.clone(),
                        capa: imagem.clone(),
                    }),
                ))
                .content(rotulado(
                    if favorito { glifo::CORACAO_CHEIO } else { glifo::CORACAO },
                    if favorito { "Nos favoritos" } else { "Favoritar" },
                )),
        ));
        if !d.capa.tipo.eh_serie() {
            let visto = self.dados.eh_visto(d.capa.tipo, &d.capa.nome, None);
            let rotulo = if visto { "Visto" } else { "Marcar como visto" };
            botoes.push(keyed(
                "visto",
                Button::new()
                    .height(36.0)
                    .automation_name(if visto { "Desmarcar como visto" } else { rotulo })
                    .on_click(ao(e, Acao::Visto(d.capa.tipo, d.capa.nome.clone(), None, !visto)))
                    .content(if visto {
                        rotulado(glifo::VISTO, rotulo).into()
                    } else {
                        View::from(rotulo)
                    }),
            ));
        }
        let versoes = d.versoes();
        if versoes.len() > 1 {
            let nomes: Vec<String> = versoes.iter().map(|v| v.to_string()).collect();
            let i = nomes.iter().position(|v| *v == d.versao).unwrap_or(0);
            let copia = nomes.clone();
            botoes.push(keyed(
                "versao",
                combo("Versão", (144.0, 36.0), nomes, i, 10, e, move |i| {
                    Acao::Versao(copia[i].clone())
                }),
            ));
        }

        let mut textos = vec![
            keyed(
                "nome",
                texto(&d.capa.nome, 36.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .text_wrapping(TextWrapping::Wrap)
                    .automation_heading_level(AutomationHeadingLevel::Level1),
            ),
            keyed(
                "info",
                texto(linha_info, CORPO)
                    .foreground(c.fraco)
                    .text_wrapping(TextWrapping::Wrap),
            ),
            keyed(
                "notas",
                self.notas(d, if extra.nota > 0 { extra.nota } else { d.info.nota_tmdb }, &c, e),
            ),
        ];
        let sinopse = self
            .fichas
            .sinopse(d.capa.tipo, &d.capa.nome)
            .or(d.info.sinopse.as_deref());
        if let Some(t) = sinopse {
            textos.push(keyed(
                "sinopse",
                texto(t, CORPO)
                    .text_wrapping(TextWrapping::Wrap)
                    .max_width(820.0)
                    .horizontal_alignment(HorizontalAlignment::Left),
            ));
        } else if self.dados.chave_tmdb.is_empty() {
            textos.push(keyed(
                "sem-sinopse",
                HyperlinkButton::new()
                    .margin(Thickness::new(-12.0, 0.0, 0.0, 0.0))
                    .on_click(ao(e, Acao::Ir(Pagina::Ajustes)))
                    .content("Ativar sinopses em Ajustes"),
            ));
        } else if let Some(f) = d.info.falta {
            textos.push(keyed(
                "falta-sinopse",
                texto(
                    match f {
                        Falta::ChaveRecusada => "Sem sinopse: o TMDB não aceitou a chave guardada em Ajustes.",
                        Falta::NaoAchou => "O TMDB não tem sinopse para este título.",
                        Falta::SemResposta => "Sem sinopse: o TMDB não respondeu. Abra o título de novo para tentar.",
                    },
                    CORPO,
                )
                .foreground(c.fraco)
                .text_wrapping(TextWrapping::Wrap),
            ));
        }
        textos.push(keyed(
            "botoes",
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
                .keyed_children(botoes),
        ));
        let topo = Grid::new()
            .column_spacing(32.0)
            .columns([GridLength::Auto, GridLength::STAR])
            .children((
                cartoes::capa_grande(&imagem, &d.capa.nome, 224.0).vertical_alignment(VerticalAlignment::Top),
                StackPanel::new()
                    .grid_column(1)
                    .spacing(12.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .keyed_children(textos),
            ));
        let mut v = vec![keyed("topo", topo)];
        match &d.conteudo {
            None => v.push(keyed(
                "espera",
                ProgressRing::new()
                    .is_active(true)
                    .width(32.0)
                    .height(32.0)
                    .automation_name("Carregando"),
            )),
            Some(Err(m)) => v.push(keyed(
                "erro",
                InfoBar::new()
                    .is_open(true)
                    .is_closable(false)
                    .severity(InfoBarSeverity::Error)
                    .title("Não foi possível abrir")
                    .message(m),
            )),
            Some(Ok(c)) => {
                if let Conteudo::Serie(_) = &**c {
                    v.push(keyed("episodios", self.episodios(d, e)));
                }
            }
        }
        if !d.colecao.is_empty() {
            let nome = d.info.colecao.as_ref().map_or("Da mesma coleção", |c| &c.0);
            v.push(self.fileira_de_capas("colecao", nome, None, &d.colecao, e));
        }
        let elenco = &d.info.elenco;
        if !elenco.is_empty() {
            v.push(
                Fileira {
                    chave: "elenco",
                    titulo: "Elenco",
                    ver_tudo: None,
                    total: elenco.len(),
                    por_vez: cartoes::colunas_pessoa(self.util()),
                    inicio: self.viradas.get("elenco").copied().unwrap_or(0),
                    altura: cartoes::ALTURA_PESSOA,
                }
                .montar(e, |i| cartoes::pessoa(&elenco[i], &c, e)),
            );
        }
        if !d.parecidos.is_empty() {
            v.push(self.fileira_de_capas("parecidos", "Parecidos na sua lista", None, &d.parecidos, e));
        }
        rolagem(StackPanel::new().spacing(24.0).margin(margem()).keyed_children(v)).into()
    }

    /// Os títulos da lista em que a pessoa atuou ou que dirigiu.
    pub(super) fn pagina_do_artista(&self, a: &Artista, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let corpo = match &a.obras {
            None => carregando(),
            Some(None) => recado(
                "O TMDB não respondeu",
                "Volte e abra a pessoa de novo para tentar outra vez.",
                &c,
            ),
            Some(Some(_)) if a.capas.is_empty() => recado(
                "Nada na sua lista",
                "Nenhum outro título com esta pessoa foi encontrado nas suas listas.",
                &c,
            ),
            Some(Some(_)) => self.grade_de_capas(a.capas.clone(), e),
        };
        pagina(&a.pessoa.nome, None, corpo)
    }

    /// Nota do IMDb, ou a do TMDB enquanto ela não chega, e o atalho para a página de lá.
    fn notas(&self, d: &Detalhe, tmdb: u8, c: &Cores, e: &Enviar) -> StackPanel {
        let mut v: Vec<KeyedView> = Vec::new();
        let valor = match d.info.nota {
            Some((n, q)) => Some((nota(n), format!("no IMDb, {} votos", votos(q)))),
            None if tmdb > 0 => Some((nota(tmdb), "no TMDB".to_string())),
            None => None,
        };
        if let Some((n, de)) = valor {
            v.push(keyed(
                "estrela",
                icone(glifo::ESTRELA, 14.0).foreground(ThemeBrush::Accent),
            ));
            v.push(keyed("nota", texto(n, SUBTITULO).font_weight(FontWeight::SEMI_BOLD)));
            v.push(keyed("votos", texto(de, CORPO).foreground(c.fraco)));
        }
        let url = match &d.info.imdb {
            Some(i) => format!("https://www.imdb.com/pt/title/{i}/"),
            None => {
                let nome = d
                    .capa
                    .nome
                    .strip_suffix(&format!(" ({})", d.capa.ano))
                    .unwrap_or(&d.capa.nome);
                format!("https://www.imdb.com/pt/find/?q={}", codificar(nome))
            }
        };
        // Sozinho na linha, o texto do link se alinha ao resto da página.
        let recuo = if v.is_empty() { -12.0 } else { 0.0 };
        v.push(keyed(
            "imdb",
            HyperlinkButton::new()
                .margin(Thickness::new(recuo, 0.0, 0.0, 0.0))
                .on_click(ao(e, Acao::Pagina(url)))
                .content("Ver no IMDb"),
        ));
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .keyed_children(v)
    }

    fn episodios(&self, d: &Detalhe, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let temporadas = d.temporadas();
        let nomes: Vec<String> = temporadas.iter().map(|t| format!("Temporada {t}")).collect();
        let i = temporadas.iter().position(|t| *t == d.temporada).unwrap_or(0);
        let copia = temporadas.clone();
        let parou = self
            .dados
            .progresso(d.capa.tipo, &d.capa.nome)
            .and_then(|p| Some((p.episodio?, f64::from(p.segundos) / f64::from(p.duracao.max(1)))));
        let linhas: Vec<KeyedView> = d
            .episodios(d.temporada)
            .map(|ep| {
                let onde = (ep.temporada, ep.numero);
                let nome = d
                    .nome_do_episodio(onde)
                    .map_or_else(|| format!("Episódio {}", ep.numero), str::to_string);
                let resumo = d.sobre(onde).map_or("", |s| s.resumo.as_str());
                let mut meio = vec![keyed("nome", linha(&nome, CORPO))];
                if !resumo.is_empty() {
                    meio.push(keyed(
                        "resumo",
                        texto(resumo, LEGENDA)
                            .foreground(c.fraco)
                            .text_wrapping(TextWrapping::Wrap)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .max_lines(2)
                            .max_width(820.0)
                            .horizontal_alignment(HorizontalAlignment::Left),
                    ));
                }
                if let Some((_, p)) = parou.filter(|p| p.0 == onde) {
                    meio.push(keyed(
                        "barra",
                        barra(p, &c)
                            .max_width(220.0)
                            .horizontal_alignment(HorizontalAlignment::Stretch),
                    ));
                }
                let visto = self.dados.eh_visto(d.capa.tipo, &d.capa.nome, Some(onde));
                let marca = botao_icone(
                    if visto { glifo::ANEL_VISTO } else { glifo::ANEL },
                    &format!("{} como visto: {nome}", if visto { "Desmarcar" } else { "Marcar" }),
                    ao(e, Acao::Visto(d.capa.tipo, d.capa.nome.clone(), Some(onde), !visto)),
                );
                let linha = Button::new()
                    .min_height(52.0)
                    .padding(Thickness::xy(12.0, 8.0))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .automation_name(&nome)
                    .on_click(ao(e, Acao::TocarTitulo(Some(onde), parou.is_some_and(|p| p.0 == onde))))
                    .content(
                        Grid::new()
                            .column_spacing(16.0)
                            .columns([GridLength::Pixel(32.0), GridLength::STAR, GridLength::Auto])
                            .children((
                                texto(ep.numero.to_string(), CORPO).foreground(c.fraco),
                                StackPanel::new()
                                    .grid_column(1)
                                    .spacing(if resumo.is_empty() { 8.0 } else { 4.0 })
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .keyed_children(meio),
                                icone(glifo::TOCAR, 14.0).grid_column(2),
                            )),
                    );
                keyed(
                    format!("{}:{}", onde.0, onde.1),
                    Grid::new()
                        .column_spacing(4.0)
                        .columns([GridLength::STAR, GridLength::Auto])
                        .children((
                            linha,
                            Grid::new()
                                .grid_column(1)
                                .opacity(if visto { 1.0 } else { 0.6 })
                                .vertical_alignment(VerticalAlignment::Center)
                                .children((marca,)),
                        )),
                )
            })
            .collect();
        let toda = d.episodios(d.temporada).all(|x| {
            self.dados
                .eh_visto(d.capa.tipo, &d.capa.nome, Some((x.temporada, x.numero)))
        });
        StackPanel::new()
            .spacing(12.0)
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        combo("Temporada", (184.0, 32.0), nomes, i, 10, e, move |i| {
                            Acao::Temporada(copia[i])
                        }),
                        Button::new()
                            .height(32.0)
                            .on_click(ao(e, Acao::TemporadaVista(!toda)))
                            .content(if toda {
                                "Desmarcar temporada"
                            } else {
                                "Marcar temporada como vista"
                            }),
                    )),
                StackPanel::new().spacing(4.0).keyed_children(linhas),
            ))
            .into()
    }

    /// Programa atual e o seguinte, para o player.
    pub(super) fn programacao(&self, canal: &str) -> String {
        let (agora, depois) = self.guia.agora(canal, sistema::agora());
        let mut t = String::new();
        if let Some(p) = agora {
            t = format!("{} · {} às {}", p.2, sistema::hora(p.0), sistema::hora(p.1));
        }
        if let Some(p) = depois {
            if !t.is_empty() {
                t += " · ";
            }
            t += &format!("A seguir: {}", p.2);
        }
        t
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn numeros_por_extenso() {
        assert_eq!(
            [980, 1500, 35_400, 1_240_000].map(votos),
            ["980", "1,5 mil", "35 mil", "1,2 mi"]
        );
        assert_eq!(nota(87), "8,7");
        assert_eq!([980, 12_301, 1_004_050].map(milhar), ["980", "12.301", "1.004.050"]);
        assert_eq!(codificar("Pão & sal"), "P%C3%A3o%20%26%20sal");
    }
}
