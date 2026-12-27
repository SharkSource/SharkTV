//! Fluent Design: medidas, letras, ícones e as cores dos recursos do WinUI 3.
//! A cor de destaque e o tema claro ou escuro vêm do Windows.

use windows_reactor::*;

pub const LEGENDA: f64 = 12.0;
pub const CORPO: f64 = 14.0;
pub const SUBTITULO: f64 = 20.0;
pub const TITULO: f64 = 28.0;
/// Distância do conteúdo até a borda da página.
pub const MARGEM: f64 = 36.0;
pub const VAO: f64 = 16.0;
pub const LATERAL: f64 = 72.0;
pub const CANTO: f64 = 8.0;

#[derive(Clone, Copy, PartialEq)]
pub struct Cores {
    /// TextFillColorSecondary.
    pub fraco: Color,
    /// LayerFillColorDefault.
    pub camada: Color,
    /// SubtleFillColorSecondary.
    pub marcado: Color,
    /// ControlStrongFillColorDefault, o trilho das barras.
    pub trilho: Color,
    /// Só para o que está no ar agora.
    pub vivo: Color,
}

const ESCURO: Cores = Cores {
    fraco: Color::argb(0xc5, 0xff, 0xff, 0xff),
    camada: Color::argb(0x4c, 0x3a, 0x3a, 0x3a),
    marcado: Color::argb(0x0f, 0xff, 0xff, 0xff),
    trilho: Color::argb(0x50, 0xff, 0xff, 0xff),
    vivo: VIVO,
};
const CLARO: Cores = Cores {
    fraco: Color::argb(0x9e, 0x00, 0x00, 0x00),
    camada: Color::argb(0x80, 0xff, 0xff, 0xff),
    marcado: Color::argb(0x0a, 0x00, 0x00, 0x00),
    trilho: Color::argb(0x45, 0x00, 0x00, 0x00),
    vivo: Color::rgb(0xc4, 0x2b, 0x1c),
};

pub fn cores(e: ColorScheme) -> Cores {
    match e {
        ColorScheme::Light => CLARO,
        _ => ESCURO,
    }
}

pub const BRANCO: Color = Color::rgb(0xff, 0xff, 0xff);
pub const PRETO: Color = Color::rgb(0, 0, 0);
/// Sobre capas e vídeo, igual nos dois temas para o texto branco ser legível.
pub const VEU: Color = Color::argb(0xb3, 0x10, 0x10, 0x10);

/// Ponto de ao vivo sobre fundo escuro.
pub const VIVO: Color = Color::rgb(0xff, 0x5a, 0x4f);

/// Glifos da Segoe Fluent Icons.
pub mod glifo {
    pub const INICIO: &str = "\u{E80F}";
    pub const VIVO: &str = "\u{E7F4}";
    pub const FILMES: &str = "\u{E8B2}";
    pub const SERIES: &str = "\u{E8F1}";
    pub const EVENTOS: &str = "\u{E787}";
    pub const RADIOS: &str = "\u{EC05}";
    pub const CORACAO: &str = "\u{EB51}";
    pub const CORACAO_CHEIO: &str = "\u{EB52}";
    pub const AJUSTES: &str = "\u{E713}";
    pub const ESQUERDA: &str = "\u{E76B}";
    pub const ABAIXO: &str = "\u{E70D}";
    pub const DIREITA: &str = "\u{E76C}";
    pub const TOCAR: &str = "\u{E768}";
    pub const PAUSAR: &str = "\u{E769}";
    pub const ANTERIOR: &str = "\u{E892}";
    pub const PROXIMO: &str = "\u{E893}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUDO: &str = "\u{E74F}";
    pub const CHEIA: &str = "\u{E740}";
    pub const JANELA: &str = "\u{E73F}";
    pub const LISTA: &str = "\u{E8FD}";
    pub const AUDIO: &str = "\u{E8C1}";
    pub const FONTES: &str = "\u{E8AB}";
    pub const FECHAR: &str = "\u{E711}";
    pub const APAGAR: &str = "\u{E74D}";
    pub const ATUALIZAR: &str = "\u{E72C}";
    pub const VOLTAR: &str = "\u{E7A7}";
    pub const AVANCAR: &str = "\u{E7A6}";
    pub const LEGENDA: &str = "\u{E7F0}";
    pub const VELOCIDADE: &str = "\u{EC4A}";
    pub const PREENCHER: &str = "\u{E799}";
    pub const VISTO: &str = "\u{E73E}";
    pub const ANEL: &str = "\u{EA3A}";
    pub const ANEL_VISTO: &str = "\u{EC61}";
    pub const ESTRELA: &str = "\u{E735}";
    pub const GRAVAR: &str = "\u{E7C8}";
    pub const PARAR: &str = "\u{E71A}";
    pub const SINO: &str = "\u{EA8F}";
    pub const LUA: &str = "\u{E708}";
    pub const LUA_CHEIA: &str = "\u{F0CE}";
    pub const JANELINHA: &str = "\u{EE49}";
    pub const VOLTA_GRANDE: &str = "\u{E8A7}";
    pub const PULAR: &str = "\u{E893}";
    pub const BANDEIRA: &str = "\u{E7C1}";
    pub const ULTIMO: &str = "\u{E81C}";
}

pub fn texto(t: impl AsRef<str>, tamanho: f64) -> TextBlock {
    TextBlock::new()
        .text(t)
        .font_family(if tamanho >= SUBTITULO {
            "Segoe UI Variable Display"
        } else if tamanho <= LEGENDA {
            "Segoe UI Variable Small"
        } else {
            "Segoe UI Variable Text"
        })
        .font_size(tamanho)
        .vertical_alignment(VerticalAlignment::Center)
}

/// Uma linha, com reticências quando não cabe.
pub fn linha(t: impl AsRef<str>, tamanho: f64) -> TextBlock {
    texto(t, tamanho)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .max_lines(1)
}

pub fn titulo(t: impl AsRef<str>) -> TextBlock {
    linha(t, TITULO)
        .font_weight(FontWeight::SEMI_BOLD)
        .automation_heading_level(AutomationHeadingLevel::Level1)
}

pub fn icone(g: &str, tamanho: f64) -> FontIcon {
    FontIcon::new().glyph(g).font_size(tamanho)
}

/// Botão discreto só com ícone; `nome` aparece na dica e nos leitores de tela.
pub fn botao_icone(g: &str, nome: &str, ao: Callback<()>) -> View {
    Button::new()
        .style(ButtonStyle::Subtle)
        .width(40.0)
        .height(36.0)
        .padding(0.0)
        .automation_name(nome)
        .on_click(ao)
        .content(icone(g, 16.0))
        .tooltip(nome)
}

pub fn rotulado(g: &str, nome: impl AsRef<str>) -> StackPanel {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((
            icone(g, 16.0),
            TextBlock::new()
                .text(nome)
                .vertical_alignment(VerticalAlignment::Center),
        ))
}

/// Marca do que está no ar agora, igual em todo o app.
pub fn ponto(cor: Color) -> Border {
    Border::new()
        .width(8.0)
        .height(8.0)
        .corner_radius(4.0)
        .background(cor)
        .vertical_alignment(VerticalAlignment::Center)
}

/// O ponto e um texto ao lado.
pub fn no_ar(t: impl AsRef<str>, tamanho: f64, cor: Color) -> StackPanel {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((ponto(cor), texto(t, tamanho).font_weight(FontWeight::SEMI_BOLD)))
}

/// Barra fina de progresso, de 0 a 1.
pub fn barra(p: f64, c: &Cores) -> Grid {
    let p = p.clamp(0.0, 1.0);
    Grid::new()
        .height(3.0)
        .columns([GridLength::Star(p.max(0.001)), GridLength::Star((1.0 - p).max(0.001))])
        .children((
            Border::new()
                .grid_column_span(2)
                .background(c.trilho)
                .corner_radius(1.5),
            Border::new().background(ThemeBrush::Accent).corner_radius(1.5),
        ))
}

pub fn cartao() -> Border {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .corner_radius(CANTO)
}

/// Opção de menu; a escolhida leva uma marca e as outras, o mesmo recuo.
pub fn marcada(nome: &str, sim: bool) -> String {
    format!("{}\u{2002}{nome}", if sim { "✓" } else { "\u{2003}" })
}

/// Opções em pílula: poucas escolhas, sempre à vista.
pub fn pilulas(opcoes: Vec<(String, bool, Callback<()>)>) -> StackPanel {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .keyed_children(
            opcoes
                .into_iter()
                .enumerate()
                .map(|(i, (nome, marcada, ao))| {
                    // Trocar o estilo de um botão pronto desfaz os cantos; por isso ele é recriado.
                    let chave = format!("{i}{marcada}");
                    let botao = Button::new()
                        .style(if marcada {
                            ButtonStyle::Accent
                        } else {
                            ButtonStyle::Default
                        })
                        .resource_overrides(
                            ResourceOverrides::new().set("ControlCornerRadius", CornerRadius::uniform(16.0)),
                        )
                        .height(32.0)
                        .padding(Thickness::xy(14.0, 0.0))
                        .on_click(ao)
                        .content(nome);
                    keyed(chave, botao)
                })
                .collect::<Vec<_>>(),
        )
}
