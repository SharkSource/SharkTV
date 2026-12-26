//! Cartões e fileiras no estilo da Microsoft Store.

use super::tema::*;
use super::{Acao, Enviar, ao};
use crate::sistema;
use nucleo::dados::{Dados, Favorito, Grupo};
use nucleo::formato::Canal;
use nucleo::formato::acervo::{Fichas, TipoTitulo};
use nucleo::formato::catalogo::Radio;
use nucleo::formato::guia::Guia;
use nucleo::imagens::{self, Pedido, Situacao};
use nucleo::notas::Pessoa;
use std::path::PathBuf;
use windows_reactor::*;

/// Largura ideal de uma capa; a real se ajusta para preencher a linha.
const LARGURA_CAPA: f64 = 150.0;
const LARGURA_CANAL: f64 = 172.0;
pub const ALTURA_CANAL: f64 = 172.0;
const LARGURA_PESSOA: f64 = 124.0;
const FOTO_PESSOA: f64 = 96.0;
pub const ALTURA_PESSOA: f64 = FOTO_PESSOA + 64.0;
/// Nome em até duas linhas e o detalhe, embaixo do pôster.
const TEXTO_CAPA: f64 = 64.0;

/// Altura do cartão de capa com esta largura.
pub fn altura_capa(largura: f64) -> f64 {
    largura * 1.5 + TEXTO_CAPA
}

/// Quantas colunas cabem e a largura de cada uma.
pub fn colunas(util: f64, ideal: f64) -> (usize, f64) {
    let n = (((util + VAO) / (ideal + VAO)) as usize).max(2);
    (n, (util - VAO * (n as f64 - 1.0)) / n as f64)
}

pub fn colunas_capa(util: f64) -> (usize, f64) {
    colunas(util, LARGURA_CAPA)
}

pub fn colunas_canal(util: f64) -> usize {
    colunas(util, LARGURA_CANAL).0
}

pub fn colunas_pessoa(util: f64) -> usize {
    colunas(util, LARGURA_PESSOA).0
}

/// O que uma capa mostra.
#[derive(Clone)]
pub struct Capa {
    pub tipo: TipoTitulo,
    pub nome: String,
    pub ano: String,
    pub imagem: Option<String>,
    /// Segunda linha; vazia usa o ano e o gênero.
    pub detalhe: String,
    pub progresso: Option<f64>,
}

pub fn nome_tipo(t: TipoTitulo) -> &'static str {
    match t {
        TipoTitulo::Filme => "Filme",
        TipoTitulo::Serie => "Série",
        TipoTitulo::Anime => "Anime",
        TipoTitulo::Dorama => "Dorama",
    }
}

/// Imagem de uma lista, com as iniciais no lugar dela até chegar ou quando não vem.
struct Foto {
    arquivo: Option<PathBuf>,
    /// Enquanto existe, a imagem está sendo buscada; ao sair da tela, o pedido é desfeito.
    _pedido: Option<Pedido>,
}

#[derive(Clone, PartialEq)]
struct DaFoto {
    url: String,
    letras: String,
    tamanho: f64,
    modo: Stretch,
    /// O destaque e os logos vêm antes das capas das fileiras, criadas primeiro.
    urgente: bool,
}

impl Component for Foto {
    type Input = DaFoto;
    /// Onde a imagem ficou; nada quando não veio ou não abriu.
    type Message = Option<PathBuf>;

    fn create(d: &DaFoto, context: &ComponentContext<Self>) -> Self {
        let (arquivo, pedido) = match imagens::situacao(&d.url) {
            Situacao::Pronta(p) => (Some(p), None),
            Situacao::Falhou => (None, None),
            Situacao::Falta => {
                let c = context.completion();
                (
                    None,
                    Some(imagens::pedir(&d.url, d.urgente, move |p| _ = c.complete(p))),
                )
            }
        };
        Self {
            arquivo,
            _pedido: pedido,
        }
    }

    fn update(&mut self, arquivo: Self::Message, _: &ComponentContext<Self>) {
        self.arquivo = arquivo;
    }

    fn view(&self, d: &DaFoto, context: &mut ViewContext<Self>) -> View {
        let imagem = self.arquivo.as_ref().and_then(|p| Image::new().source_file(p).ok());
        match imagem {
            Some(i) => i
                .stretch(d.modo)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .on_failed(context.message(None))
                .into(),
            None => letras(&d.letras, d.tamanho).into(),
        }
    }
}

fn letras(t: &str, tamanho: f64) -> TextBlock {
    texto(t, tamanho)
        .horizontal_alignment(HorizontalAlignment::Center)
        .opacity(0.5)
}

/// A chave é o endereço: outra imagem é outro componente, e o pedido da anterior cai.
fn foto(url: &Option<String>, nome: &str, tamanho: f64, modo: Stretch, urgente: bool) -> KeyedView {
    match url {
        Some(u) => keyed(
            u.as_str(),
            // Sem chave própria: ela valeria para a janela toda, e a mesma capa se repete nas fileiras.
            View::component::<Foto>(DaFoto {
                url: u.clone(),
                letras: iniciais(nome),
                tamanho,
                modo,
                urgente,
            }),
        ),
        None => keyed("letras", letras(&iniciais(nome), tamanho)),
    }
}

/// Coração no canto do cartão: discreto até ser marcado.
fn coracao(e: &Enviar, marcado: bool, f: Favorito, sobre_imagem: bool) -> View {
    let nome = if marcado {
        "Remover dos favoritos"
    } else {
        "Adicionar aos favoritos"
    };
    let g = if marcado { glifo::CORACAO_CHEIO } else { glifo::CORACAO };
    let forca = match (marcado, sobre_imagem) {
        (true, _) => 1.0,
        // Sobre um pôster claro, menos que isto não se vê.
        (false, true) => 0.7,
        (false, false) => 0.5,
    };
    no_canto(e, g, nome, Acao::Favoritar(f), sobre_imagem, forca)
}

/// Botão redondo no canto de cima do cartão.
fn no_canto(e: &Enviar, g: &str, nome: &str, a: Acao, sobre_imagem: bool, forca: f64) -> View {
    let desenho = icone(g, 12.0);
    let desenho = if sobre_imagem {
        desenho.foreground(BRANCO)
    } else {
        desenho
    };
    Border::new()
        .background(if sobre_imagem { VEU } else { Color::transparent() })
        .opacity(forca)
        .corner_radius(14.0)
        .width(28.0)
        .height(28.0)
        .margin(8.0)
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Top)
        .content(
            Button::new()
                .style(ButtonStyle::Subtle)
                .resource_overrides(ResourceOverrides::new().set("ControlCornerRadius", CornerRadius::uniform(14.0)))
                .width(28.0)
                .height(28.0)
                .padding(0.0)
                .automation_name(nome)
                .on_click(ao(e, a))
                .content(desenho),
        )
        .tooltip(nome)
}

/// Botão que ocupa o cartão inteiro, sem margem nem contorno próprios.
fn superficie(nome: &str, a: Callback<()>, conteudo: impl Into<View>) -> Button {
    Button::new()
        .style(ButtonStyle::Subtle)
        .padding(0.0)
        .resource_overrides(ResourceOverrides::new().set("ControlCornerRadius", CornerRadius::uniform(CANTO)))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .vertical_content_alignment(VerticalAlignment::Stretch)
        .automation_name(nome)
        .on_click(a)
        .content(conteudo)
}

pub fn capa(c: &Capa, dados: &Dados, fichas: &Fichas, cores: &Cores, e: &Enviar) -> View {
    let url = c.imagem.clone().or_else(|| fichas.capa(c.tipo, &c.nome));
    let detalhe = if c.detalhe.is_empty() {
        let genero = fichas.generos(c.tipo, &c.nome).unwrap_or_default();
        let genero = genero.split(',').next().unwrap_or("").to_string();
        let genero = if genero.is_empty() {
            nome_tipo(c.tipo).to_string()
        } else {
            genero
        };
        if c.ano.is_empty() {
            genero
        } else {
            format!("{} · {genero}", c.ano)
        }
    } else {
        c.detalhe.clone()
    };
    // O ano já aparece embaixo.
    let nome = c.nome.strip_suffix(&format!(" ({})", c.ano)).unwrap_or(&c.nome);
    let grupo = Grupo::Titulo(c.tipo);
    let mut camadas: Vec<KeyedView> = Vec::with_capacity(4);
    if dados.eh_visto(c.tipo, &c.nome, None) {
        camadas.push(keyed(
            "visto",
            Border::new()
                .background(VEU)
                .corner_radius(14.0)
                .width(28.0)
                .height(28.0)
                .margin(8.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .content(icone(glifo::VISTO, 12.0).foreground(BRANCO).automation_name("Visto")),
        ));
    }
    if let Some(p) = c.progresso {
        camadas.push(keyed(
            "progresso",
            barra(p, cores)
                .margin(8.0)
                .vertical_alignment(VerticalAlignment::Bottom),
        ));
    }
    let f = Favorito {
        grupo,
        nome: c.nome.clone(),
        ano: c.ano.clone(),
        capa: url.clone(),
    };
    let abrir = if c.progresso.is_some() {
        Acao::Continuar(c.tipo, c.nome.clone())
    } else {
        Acao::Abrir(c.tipo, c.nome.clone())
    };
    let cartaz = Grid::new()
        .rows([GridLength::STAR, GridLength::Pixel(TEXTO_CAPA)])
        .children((
            poster(&url, nome, 28.0, false, camadas),
            StackPanel::new()
                .grid_row(1)
                .margin(Thickness::new(4.0, 8.0, 4.0, 0.0))
                .children((
                    texto(nome, CORPO)
                        .line_height(20.0)
                        .max_lines(2)
                        .text_wrapping(TextWrapping::Wrap)
                        .text_trimming(TextTrimming::CharacterEllipsis),
                    linha(detalhe, LEGENDA).foreground(cores.fraco),
                )),
        ));
    Grid::new()
        .children((
            superficie(nome, ao(e, abrir), cartaz),
            if c.progresso.is_some() {
                no_canto(
                    e,
                    glifo::FECHAR,
                    "Remover de Continuar assistindo",
                    Acao::Esquecer(c.tipo, c.nome.clone()),
                    true,
                    0.7,
                )
            } else {
                coracao(e, dados.eh_favorito(grupo, &c.nome), f, true)
            },
        ))
        .into()
}

/// Foto redonda, nome e personagem.
pub fn pessoa(p: &Pessoa, cores: &Cores, e: &Enviar) -> View {
    let nome = if p.papel.is_empty() {
        p.nome.clone()
    } else {
        format!("{}, como {}", p.nome, p.papel)
    };
    let no_meio = |t: &str, tamanho: f64| linha(t, tamanho).horizontal_alignment(HorizontalAlignment::Center);
    superficie(
        &nome,
        ao(e, Acao::Pessoa(p.clone())),
        StackPanel::new().margin(Thickness::new(4.0, 8.0, 4.0, 0.0)).children((
            Border::new()
                .background(ThemeBrush::CardBackground)
                .width(FOTO_PESSOA)
                .height(FOTO_PESSOA)
                .corner_radius(FOTO_PESSOA / 2.0)
                .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
                .horizontal_alignment(HorizontalAlignment::Center)
                .content(Grid::new().keyed_children([foto(&p.foto, &p.nome, 24.0, Stretch::UniformToFill, false)])),
            no_meio(&p.nome, CORPO),
            no_meio(&p.papel, LEGENDA).foreground(cores.fraco),
        )),
    )
    .tooltip(nome)
}

/// O pôster e o que vai por cima dele. As iniciais ficam atrás, para quando a imagem não vem.
fn poster(url: &Option<String>, nome: &str, letra: f64, urgente: bool, sobre: Vec<KeyedView>) -> Border {
    let mut v = vec![foto(url, nome, letra, Stretch::UniformToFill, urgente)];
    v.extend(sobre);
    cartao().content(Grid::new().keyed_children(v))
}

/// Capa da página do título e do destaque; a altura segue a proporção de um pôster.
pub fn capa_grande(url: &Option<String>, nome: &str, largura: f64) -> Border {
    poster(url, nome, largura * 0.22, true, Vec::new())
        .width(largura)
        .height(largura * 1.5)
}

/// `104` para "104 FM Natal", `CA` para "Canal Atlântico".
fn iniciais(nome: &str) -> String {
    let primeira = nome.split_whitespace().next().unwrap_or("");
    if primeira.starts_with(|c: char| c.is_ascii_digit()) && primeira.len() <= 5 {
        return primeira.to_uppercase();
    }
    nome.split_whitespace()
        .take(2)
        .filter_map(|p| p.chars().next())
        .collect::<String>()
        .to_uppercase()
}

/// Logo do canal ou, sem ele, as iniciais.
pub fn logo(url: &Option<String>, nome: &str, tamanho: f64) -> Grid {
    Grid::new().width(tamanho * 1.5).height(tamanho).keyed_children([foto(
        url,
        nome,
        tamanho * 0.36,
        Stretch::Uniform,
        true,
    )])
}

pub fn canal(c: &Canal, guia: &Guia, dados: &Dados, cores: &Cores, e: &Enviar) -> View {
    let agora = sistema::agora();
    let (programa, _) = guia.agora(&c.nome, agora);
    let (texto, andamento) = match programa {
        Some(p) => (p.2.as_str(), Some((agora - p.0) as f64 / (p.1 - p.0).max(1) as f64)),
        None => (c.categoria.as_str(), None),
    };
    let mut base = vec![
        keyed("nome", linha(&c.nome, CORPO).font_weight(FontWeight::SEMI_BOLD)),
        keyed("programa", linha(texto, LEGENDA).foreground(cores.fraco)),
    ];
    // Sem programa, a barra continua ocupando o lugar, para os nomes da linha ficarem na mesma altura.
    base.push(keyed(
        "barra",
        barra(andamento.unwrap_or(0.0), cores).opacity(if andamento.is_some() { 1.0 } else { 0.0 }),
    ));
    quadro(
        &c.nome,
        &c.logo,
        base,
        Acao::Assistir(c.nome.clone()),
        Favorito {
            grupo: Grupo::Canal,
            nome: c.nome.clone(),
            ano: String::new(),
            capa: c.logo.clone(),
        },
        dados,
        e,
    )
}

pub fn radio(r: &Radio, dados: &Dados, cores: &Cores, e: &Enviar) -> View {
    let detalhe = [r.estilo.as_str(), r.uf.as_str()]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    quadro(
        &r.nome,
        &r.logo,
        vec![
            keyed("nome", linha(&r.nome, CORPO).font_weight(FontWeight::SEMI_BOLD)),
            keyed("detalhe", linha(detalhe, LEGENDA).foreground(cores.fraco)),
        ],
        Acao::Ouvir(r.nome.clone()),
        Favorito {
            grupo: Grupo::Radio,
            nome: r.nome.clone(),
            ano: String::new(),
            capa: r.logo.clone(),
        },
        dados,
        e,
    )
}

fn quadro(
    nome: &str,
    url: &Option<String>,
    base: Vec<KeyedView>,
    acao: Acao,
    f: Favorito,
    dados: &Dados,
    e: &Enviar,
) -> View {
    let marcado = dados.eh_favorito(f.grupo, nome);
    Grid::new()
        .children((
            cartao().content(superficie(
                nome,
                ao(e, acao),
                Grid::new().rows([GridLength::STAR, GridLength::Auto]).children((
                    logo(url, nome, 56.0).horizontal_alignment(HorizontalAlignment::Center),
                    StackPanel::new()
                        .grid_row(1)
                        .spacing(4.0)
                        .margin(Thickness::new(12.0, 0.0, 12.0, 12.0))
                        .keyed_children(base),
                )),
            )),
            coracao(e, marcado, f, false),
        ))
        .into()
}

/// Fileira paginada: mostra o que cabe e as setas trazem o resto.
pub struct Fileira<'a> {
    pub chave: &'a str,
    pub titulo: &'a str,
    /// Página aberta pelo título.
    pub ver_tudo: Option<Acao>,
    pub total: usize,
    pub por_vez: usize,
    pub inicio: usize,
    pub altura: f64,
}

impl Fileira<'_> {
    pub fn montar(self, e: &Enviar, item: impl Fn(usize) -> View) -> KeyedView {
        let ultimo = self.total.saturating_sub(self.por_vez);
        let inicio = self.inicio.min(ultimo);
        let nome = texto(self.titulo, SUBTITULO)
            .font_weight(FontWeight::SEMI_BOLD)
            .automation_heading_level(AutomationHeadingLevel::Level2);
        let titulo: View = match self.ver_tudo.clone() {
            Some(a) => Button::new()
                .style(ButtonStyle::Subtle)
                .padding(Thickness::xy(8.0, 2.0))
                .margin(Thickness::new(-9.0, 0.0, 0.0, 0.0))
                .automation_name(format!("Ver tudo: {}", self.titulo))
                .on_click(ao(e, a))
                .content(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .children((nome, icone(glifo::DIREITA, 14.0))),
                )
                .into(),
            None => nome.into(),
        };
        let seta = |g: &str, nome: &str, para: usize| {
            Button::new()
                .style(ButtonStyle::Subtle)
                .width(32.0)
                .height(32.0)
                .padding(0.0)
                .is_enabled(para != inicio)
                .automation_name(nome)
                .on_click(ao(e, Acao::Virar(self.chave.to_string(), para)))
                .content(icone(g, 12.0))
        };
        let mut direita = Vec::new();
        if let Some(a) = self.ver_tudo {
            direita.push(keyed(
                "mais",
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .height(32.0)
                    .padding(Thickness::xy(12.0, 0.0))
                    .automation_name(format!("Ver mais: {}", self.titulo))
                    .on_click(ao(e, a))
                    .content("Ver mais"),
            ));
        }
        if ultimo > 0 {
            direita.push(keyed(
                "antes",
                seta(glifo::ESQUERDA, "Anteriores", inicio.saturating_sub(self.por_vez)),
            ));
            direita.push(keyed(
                "depois",
                seta(glifo::DIREITA, "Próximos", (inicio + self.por_vez).min(ultimo)),
            ));
        }
        let cab = [
            keyed("titulo", titulo),
            keyed(
                "direita",
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(4.0)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .keyed_children(direita),
            ),
        ];
        let itens = (inicio..(inicio + self.por_vez).min(self.total)).collect::<Vec<_>>();
        keyed(
            self.chave,
            StackPanel::new().spacing(12.0).children((
                Grid::new().height(32.0).keyed_children(cab),
                linha_de(self.por_vez, self.altura, itens.into_iter().map(|i| (i, item(i)))),
            )),
        )
    }
}

/// Uma linha com `n` colunas iguais.
pub fn linha_de(n: usize, altura: f64, itens: impl Iterator<Item = (usize, View)>) -> Grid {
    Grid::new()
        .height(altura)
        .column_spacing(VAO)
        .columns(vec![GridLength::STAR; n])
        .keyed_children(
            itens
                .enumerate()
                .map(|(coluna, (i, v))| keyed(i.to_string(), Border::new().grid_column(coluna as i32).content(v))),
        )
}

/// Grade que só cria as linhas visíveis.
pub fn grade(
    versao: u64,
    total: usize,
    n: usize,
    altura: f64,
    item: impl Fn(usize) -> View + 'static,
) -> ItemsRepeater {
    ItemsRepeater::new().virtual_source(VirtualSource::new(
        versao,
        total.div_ceil(n),
        |l| l.to_string(),
        move |l| {
            let de = l * n;
            linha_de(n, altura, (de..(de + n).min(total)).map(|i| (i, item(i))))
                .margin(Thickness::new(0.0, 0.0, 0.0, VAO))
        },
    ))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn colunas_preenchem_a_linha() {
        let (n, l) = colunas(1288.0, 150.0);
        assert_eq!(n, 7);
        assert!((l * 7.0 + VAO * 6.0 - 1288.0).abs() < 0.01);
        assert_eq!(colunas(100.0, 150.0).0, 2);
        assert_eq!(iniciais("canal atlântico sul"), "CA");
        assert_eq!(iniciais("104 FM Natal"), "104");
        assert_eq!(iniciais("102.3 FM"), "102.3");
    }
}
