//! Listas, qualidade e privacidade.

use super::paginas::{combo, milhar};
use super::tema::*;
use super::tocador::{CORES, TAMANHOS};
use super::{Acao, Enviar, Janela, Message, Novidade, ao};
use nucleo::atualizacao::{self, Nova};
use nucleo::dados::{AoFechar, Legenda, Lista, MAIOR_ALTURA};
use nucleo::player::Saida;
use std::path::PathBuf;
use std::rc::Rc;
use windows_reactor::*;

/// Lista sendo adicionada.
#[derive(Clone, Default)]
pub struct Formulario {
    /// 0: Saimo, 1: link, 2: arquivo.
    pub tipo: usize,
    pub primeiro: String,
    pub segundo: String,
}

const TIPOS: [&str; 3] = ["Lista do Saimo TV", "Link M3U ou Xtream", "Arquivo M3U"];
const ALTURAS: [(u32, &str); 6] = [
    (480, "480p, economiza internet"),
    (720, "720p"),
    (1080, "1080p"),
    (1440, "1440p"),
    (2160, "4K"),
    (MAIOR_ALTURA, "A maior disponível"),
];

const FECHAR: [(AoFechar, &str); 3] = [
    (AoFechar::Ficar, "Ficar perto do relógio"),
    (AoFechar::SeMarcado, "Ficar só com algo marcado"),
    (AoFechar::Sair, "Encerrar"),
];

/// Minutos guardados do canal ao vivo.
const REVER: [(u16, &str); 4] = [
    (0, "Desligado"),
    (15, "Até 15 minutos"),
    (30, "Até 30 minutos"),
    (60, "Até 1 hora"),
];

/// O que a lista de saídas de som mostra, e a escolhida nela. A escolhida continua na lista desconectada.
fn opcoes_de_som(ligadas: &[Saida], escolhida: Option<&Saida>) -> (Vec<(String, Option<Saida>)>, usize) {
    let mut v = vec![("Igual ao Windows".to_string(), None)];
    v.extend(ligadas.iter().map(|s| (s.nome.clone(), Some(s.clone()))));
    let Some(e) = escolhida else { return (v, 0) };
    let i = match ligadas.iter().position(|s| s.id == e.id) {
        Some(i) => i + 1,
        None => {
            v.push((format!("{} (desconectada)", e.nome), Some(e.clone())));
            v.len() - 1
        }
    };
    (v, i)
}

fn eh_link(t: &str) -> bool {
    let t = t.trim();
    t.starts_with("http://") || t.starts_with("https://")
}

/// Só o servidor: o resto do link pode ter usuário e senha.
fn servidor(url: &str) -> &str {
    let depois = url.split("://").nth(1).unwrap_or(url);
    let s = depois.split(['/', '?']).next().unwrap_or(depois);
    s.rsplit('@').next().unwrap_or(s)
}

impl Formulario {
    /// A lista pronta para guardar, se o que foi preenchido basta.
    pub fn lista(&self) -> Option<Lista> {
        let (a, b) = (self.primeiro.trim(), self.segundo.trim());
        let vale = |t: &str| t.is_empty() || eh_link(t);
        match self.tipo {
            0 => (vale(a) && vale(b) && !(a.is_empty() && b.is_empty())).then(|| Lista::Saimo {
                canais: a.into(),
                filmes: b.into(),
            }),
            1 => eh_link(a).then(|| Lista::Link {
                nome: servidor(a).into(),
                url: a.into(),
            }),
            _ => (!a.is_empty()).then(|| {
                let caminho = PathBuf::from(a);
                Lista::Arquivo {
                    nome: caminho.file_stem().unwrap_or_default().to_string_lossy().into(),
                    caminho,
                }
            }),
        }
    }
}

fn campo(
    rotulo: &str,
    dica: &str,
    valor: &str,
    e: &Enviar,
    mudar: impl Fn(String) -> Formulario + 'static,
) -> StackPanel {
    StackPanel::new().spacing(8.0).children((
        texto(rotulo, CORPO),
        TextBox::new()
            .automation_name(rotulo)
            .placeholder_text(dica)
            .text(valor)
            .on_text_changed(e.callback(move |t: Rc<str>| Message::Acao(Acao::Formulario(mudar(t.to_string()))))),
    ))
}

impl Janela {
    fn adicionar(&self, e: &Enviar) -> View {
        let f = &self.formulario;
        let c = cores(self.esquema);
        let tipos = pilulas(
            TIPOS
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    let novo = Formulario {
                        tipo: i,
                        ..Formulario::default()
                    };
                    (n.to_string(), f.tipo == i, ao(e, Acao::Formulario(novo)))
                })
                .collect(),
        );
        let com = |segundo: bool| {
            let f = f.clone();
            move |t: String| {
                let mut f = f.clone();
                if segundo {
                    f.segundo = t
                } else {
                    f.primeiro = t
                }
                f
            }
        };
        let mut v = vec![keyed("tipos", tipos)];
        match f.tipo {
            0 => {
                v.push(keyed(
                    "a",
                    campo("Endereço dos canais", "https://…", &f.primeiro, e, com(false)),
                ));
                v.push(keyed(
                    "b",
                    campo("Endereço dos filmes e séries", "https://…", &f.segundo, e, com(true)),
                ));
            }
            1 => v.push(keyed(
                "c",
                campo("Link da lista", "https://…", &f.primeiro, e, com(false)),
            )),
            _ => v.push(keyed(
                "d",
                Grid::new()
                    .column_spacing(8.0)
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        campo("Arquivo", "Caminho do arquivo .m3u", &f.primeiro, e, com(false)),
                        Button::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Bottom)
                            .on_click(ao(e, Acao::EscolherArquivo))
                            .content("Procurar…"),
                    )),
            )),
        }
        let ajuda = match f.tipo {
            0 => "Os mesmos endereços usados no Saimo TV. Um dos dois já basta.",
            1 => "Serve o link .m3u ou o get.php com usuário e senha, dado pelo seu provedor.",
            _ => "O arquivo é lido de novo a cada abertura do app.",
        };
        v.push(keyed(
            "ajuda",
            texto(ajuda, LEGENDA)
                .foreground(c.fraco)
                .text_wrapping(TextWrapping::Wrap),
        ));
        let mut botoes = vec![keyed(
            "adicionar",
            Button::new()
                .style(ButtonStyle::Accent)
                .is_enabled(f.lista().is_some())
                .on_click(ao(e, Acao::AdicionarLista))
                .content("Adicionar lista"),
        )];
        if self.adicionando {
            botoes.push(keyed(
                "cancelar",
                Button::new()
                    .on_click(ao(e, Acao::AbrirFormulario(false)))
                    .content("Cancelar"),
            ));
        }
        v.push(keyed(
            "botoes",
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .keyed_children(botoes),
        ));
        cartao()
            .padding(20.0)
            .content(StackPanel::new().spacing(16.0).keyed_children(v))
            .into()
    }

    pub(super) fn boas_vindas(&self, e: &Enviar) -> StackPanel {
        StackPanel::new()
            .spacing(16.0)
            .max_width(720.0)
            .margin(Thickness::new(MARGEM, 48.0, MARGEM, 24.0))
            .children((
                titulo("Adicione a sua lista"),
                texto(
                    "O SharkTV toca as listas que você já tem. Elas ficam guardadas só neste computador, cifradas para o seu usuário do Windows.",
                    CORPO,
                )
                .foreground(cores(self.esquema).fraco)
                .text_wrapping(TextWrapping::Wrap),
                self.adicionar(e),
            ))
    }

    fn uma_lista(i: usize, l: &Lista, c: &Cores, e: &Enviar) -> KeyedView {
        let (nome, detalhe) = match l {
            Lista::Saimo { canais, filmes } => (
                "Lista do Saimo TV".to_string(),
                match (canais.is_empty(), filmes.is_empty()) {
                    (false, false) => format!("Canais, filmes e séries · {}", servidor(canais)),
                    (false, true) => format!("Canais · {}", servidor(canais)),
                    _ => format!("Filmes e séries · {}", servidor(filmes)),
                },
            ),
            Lista::Link { nome, .. } => (nome.clone(), "Link M3U ou Xtream".into()),
            Lista::Arquivo { nome, caminho } => (nome.clone(), caminho.to_string_lossy().into_owned()),
        };
        keyed(
            format!("{i}:{nome}"),
            cartao().padding(Thickness::xy(16.0, 12.0)).content(
                Grid::new()
                    .column_spacing(12.0)
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        StackPanel::new()
                            .spacing(2.0)
                            .children((linha(&nome, CORPO), linha(detalhe, LEGENDA).foreground(c.fraco))),
                        Grid::new().grid_column(1).children((botao_icone(
                            glifo::APAGAR,
                            "Remover lista",
                            ao(e, Acao::RemoverLista(i)),
                        ),)),
                    )),
            ),
        )
    }

    /// O que dizer da versão e o que o botão ao lado faz; sem botão, há algo em andamento.
    fn situacao_da_versao(&self) -> (String, Option<(&'static str, Acao)>) {
        let procurar = Some(("Procurar agora", Acao::ProcurarVersao));
        let nova = |n: &Nova| {
            if n.instalavel() {
                "Atualizar"
            } else {
                "Abrir página de download"
            }
        };
        match &self.novidade {
            Novidade::Nenhuma => (
                atualizacao::baixada().map_or_else(
                    || "Versão instalada.".into(),
                    |v| format!("A versão {v} foi baixada e entra quando você não estiver usando o app."),
                ),
                procurar,
            ),
            Novidade::Procurando => ("Procurando…".into(), None),
            Novidade::EmDia => ("Você está na versão mais recente.".into(), procurar),
            Novidade::Nova(n) => (
                format!("A versão {} está disponível.", n.versao),
                Some((nova(n), Acao::Instalar)),
            ),
            Novidade::Baixando(n, p) => (format!("Baixando a versão {}: {p}%", n.versao), None),
            Novidade::Pronta(n, _) => (
                format!(
                    "A versão {} já foi baixada. O app fecha, instala e abre de novo.",
                    n.versao
                ),
                Some(("Instalar e reabrir", Acao::Instalar)),
            ),
            Novidade::Instalando => ("Instalando. O app já vai fechar e abrir de novo.".into(), None),
            Novidade::Falhou(e) => (format!("Não deu certo: {e}."), procurar),
        }
    }

    /// Aviso no alto da página enquanto há uma versão nova.
    pub(super) fn faixa_da_versao(&self, c: &Cores, e: &Enviar) -> Option<View> {
        let mostra = match self.novidade {
            Novidade::Nova(_) | Novidade::Pronta(..) => !self.adiada,
            Novidade::Baixando(..) | Novidade::Instalando => true,
            _ => false,
        };
        if !mostra {
            return None;
        }
        let (situacao, botao) = self.situacao_da_versao();
        let mut botoes = Vec::new();
        if let Some((nome, acao)) = botao {
            botoes.push(keyed(
                "sim",
                Button::new()
                    .style(ButtonStyle::Accent)
                    .on_click(ao(e, acao))
                    .content(nome),
            ));
            botoes.push(keyed(
                "nao",
                Button::new().on_click(ao(e, Acao::AdiarVersao)).content("Agora não"),
            ));
        }
        Some(
            cartao()
                .margin(Thickness::new(MARGEM, 16.0, MARGEM, 0.0))
                .padding(Thickness::xy(16.0, 12.0))
                .content(
                    Grid::new()
                        .column_spacing(16.0)
                        .columns([GridLength::STAR, GridLength::Auto])
                        .children((
                            StackPanel::new()
                                .spacing(2.0)
                                .vertical_alignment(VerticalAlignment::Center)
                                .children((
                                    texto("Atualização do SharkTV", CORPO),
                                    texto(situacao, LEGENDA)
                                        .foreground(c.fraco)
                                        .text_wrapping(TextWrapping::Wrap),
                                )),
                            StackPanel::new()
                                .grid_column(1)
                                .orientation(Orientation::Horizontal)
                                .vertical_alignment(VerticalAlignment::Center)
                                .spacing(8.0)
                                .keyed_children(botoes),
                        )),
                )
                .into(),
        )
    }

    pub(super) fn ajustes(&self, e: &Enviar) -> View {
        let c = cores(self.esquema);
        let grupo = |t: &str| {
            texto(t, SUBTITULO)
                .font_weight(FontWeight::SEMI_BOLD)
                .margin(Thickness::new(0.0, 16.0, 0.0, 0.0))
                .automation_heading_level(AutomationHeadingLevel::Level2)
        };
        let opcao = |nome: &str, detalhe: &str, controle: View| {
            cartao().padding(Thickness::xy(16.0, 12.0)).content(
                Grid::new()
                    .column_spacing(16.0)
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        StackPanel::new()
                            .spacing(2.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((
                                texto(nome, CORPO),
                                texto(detalhe, LEGENDA)
                                    .foreground(c.fraco)
                                    .text_wrapping(TextWrapping::Wrap),
                            )),
                        Grid::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((controle,)),
                    )),
            )
        };
        let mut v = vec![keyed("titulo", titulo("Ajustes")), keyed("listas", grupo("Listas"))];
        v.extend(
            self.dados
                .listas
                .iter()
                .enumerate()
                .map(|(i, l)| Self::uma_lista(i, l, &c, e)),
        );
        if !self.dados.listas.is_empty() {
            let situacao = if self.carregando {
                "Carregando…".to_string()
            } else {
                format!(
                    "{} canais, {} filmes e séries, {} rádios",
                    milhar(self.canais.len()),
                    milhar(self.titulos.len()),
                    milhar(self.radios.len())
                )
            };
            v.push(keyed(
                "atualizar",
                opcao(
                    "Atualizar listas",
                    &situacao,
                    Button::new()
                        .is_enabled(!self.carregando)
                        .on_click(ao(e, Acao::Atualizar))
                        .content("Atualizar agora")
                        .into(),
                ),
            ));
        }
        if self.dados.listas.is_empty() || self.adicionando {
            v.push(keyed("nova", self.adicionar(e)));
        } else {
            v.push(keyed(
                "outra",
                opcao(
                    "Outra lista",
                    "Saimo TV, link M3U ou Xtream, ou um arquivo do computador.",
                    Button::new()
                        .on_click(ao(e, Acao::AbrirFormulario(true)))
                        .content("Adicionar lista")
                        .into(),
                ),
            ));
        }
        v.push(keyed("reproducao", grupo("Reprodução")));
        let atual = ALTURAS
            .iter()
            .position(|a| a.0 >= self.dados.altura_maxima)
            .unwrap_or(ALTURAS.len() - 1);
        v.push(keyed(
            "qualidade",
            opcao(
                "Qualidade máxima",
                "Usada quando o canal oferece mais de uma. Vale a partir do próximo vídeo.",
                combo(
                    "Qualidade máxima",
                    (224.0, 32.0),
                    ALTURAS.map(|a| a.1.to_string()).to_vec(),
                    atual,
                    10,
                    e,
                    |i| Acao::Altura(ALTURAS[i].0),
                ),
            ),
        ));
        let (opcoes, atual) = opcoes_de_som(&self.saidas, self.dados.saida.as_ref());
        v.push(keyed(
            "saida",
            opcao(
                "Saída de som",
                "Se ela for desconectada, o som sai pela padrão do Windows até ela voltar.",
                combo(
                    "Saída de som",
                    (224.0, 32.0),
                    opcoes.iter().map(|o| o.0.clone()).collect(),
                    atual,
                    10,
                    e,
                    move |i| Acao::Saida(opcoes[i].1.clone()),
                ),
            ),
        ));
        let l = &self.dados.legenda;
        for (chave, nome, opcoes, atual) in [
            ("letra", "Tamanho da legenda", TAMANHOS, l.tamanho),
            ("cor", "Cor da legenda", CORES, l.cor),
        ] {
            let l = l.clone();
            let mudar = move |i: usize| {
                let i = i as u8;
                Acao::Legenda(if chave == "cor" {
                    Legenda { cor: i, ..l.clone() }
                } else {
                    Legenda {
                        tamanho: i,
                        ..l.clone()
                    }
                })
            };
            let opcoes = opcoes.map(String::from).to_vec();
            v.push(keyed(
                chave,
                opcao(
                    nome,
                    "Também muda no botão de legendas do player.",
                    combo(nome, (224.0, 32.0), opcoes, usize::from(atual), 10, e, mudar),
                ),
            ));
        }
        let atual = REVER.iter().position(|r| r.0 >= self.dados.rever_canal).unwrap_or(2);
        v.push(keyed(
            "rever",
            opcao(
                "Voltar o canal ao vivo",
                "Guarda a parte já exibida em um arquivo temporário, apagado quando o canal fecha. Meia hora ocupa de 1 a 2 GB. Vale a partir do próximo canal.",
                combo(
                    "Voltar o canal ao vivo",
                    (224.0, 32.0),
                    REVER.map(|r| r.1.to_string()).to_vec(),
                    atual,
                    10,
                    e,
                    |i| Acao::ReverCanal(REVER[i].0),
                ),
            ),
        ));
        v.push(keyed(
            "aberturas",
            opcao(
                "Pular aberturas sozinho",
                "Desligado, aparece um botão durante a abertura. Funciona nos episódios que alguém já marcou no TheIntroDB ou no IntroDB e nas séries que você marcar, com a tecla A durante o episódio.",
                ToggleSwitch::new()
                    .min_width(0.0)
                    .is_on(self.dados.pular_aberturas)
                    .automation_name("Pular aberturas sozinho")
                    .on_content("")
                    .off_content("")
                    .on_toggled(e.callback(|s: bool| Message::Acao(Acao::PularAberturas(s))))
                    .into(),
            ),
        ));
        let atual = FECHAR.iter().position(|f| f.0 == self.dados.ao_fechar).unwrap_or(0);
        v.push(keyed(
            "fechar",
            opcao(
                "Ao fechar a janela",
                "Perto do relógio, o SharkTV continua avisando e gravando o que você marcou. Para encerrar, clique no ícone com o botão direito.",
                combo(
                    "Ao fechar a janela",
                    (224.0, 32.0),
                    FECHAR.map(|f| f.1.to_string()).to_vec(),
                    atual,
                    10,
                    e,
                    |i| Acao::AoFechar(FECHAR[i].0),
                ),
            ),
        ));
        v.push(keyed("informacoes", grupo("Notas e sinopses")));
        let chave =
            |nome: &str, ajuda: &str, dica: &str, texto_atual: &str, guardada: &str, acoes: [Acao; 2], mudou| {
                cartao().padding(Thickness::xy(16.0, 12.0)).content(
                    StackPanel::new().spacing(12.0).children((
                        texto(nome, CORPO),
                        texto(ajuda, LEGENDA)
                            .foreground(c.fraco)
                            .text_wrapping(TextWrapping::Wrap),
                        Grid::new()
                            .column_spacing(8.0)
                            .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                            .children((
                                TextBox::new()
                                    .automation_name(nome)
                                    .placeholder_text(dica)
                                    .text(texto_atual)
                                    .on_text_changed(e.callback(mudou)),
                                Button::new()
                                    .grid_column(1)
                                    .is_enabled(texto_atual.trim() != guardada)
                                    .on_click(ao(e, acoes[0].clone()))
                                    .content("Guardar"),
                                HyperlinkButton::new()
                                    .grid_column(2)
                                    .on_click(ao(e, acoes[1].clone()))
                                    .content("Conseguir uma chave"),
                            )),
                    )),
                )
            };
        let mudou_tmdb: fn(Rc<str>) -> Message = |t| Message::Acao(Acao::ChaveTmdb(t.to_string()));
        v.push(keyed(
            "tmdb",
            chave(
                "Chave do TMDB, para sinopses e filtros",
                "As notas do IMDb funcionam sem chave. Para as sinopses em português, os nomes dos episódios, recomendações melhores e os filtros de Filmes e Séries, crie uma conta gratuita no TMDB, peça uma chave de API e cole aqui. Ela fica cifrada neste computador.",
                "Chave da API ou token de leitura",
                &self.chave,
                &self.dados.chave_tmdb,
                [
                    Acao::GuardarChave,
                    Acao::Pagina("https://www.themoviedb.org/settings/api".into()),
                ],
                mudou_tmdb,
            ),
        ));
        v.push(keyed("copia", grupo("Cópia dos dados")));
        v.push(keyed(
            "exportar",
            opcao(
                "Exportar e importar",
                "Favoritos, histórico, vistos e listas em um arquivo. Ele não é cifrado e pode conter o usuário e a senha das suas listas: guarde-o em lugar seguro. Importar soma ao que já existe.",
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        Button::new().on_click(ao(e, Acao::Exportar)).content("Exportar…"),
                        Button::new().on_click(ao(e, Acao::Importar)).content("Importar…"),
                    ))
                    .into(),
            ),
        ));
        v.push(keyed("conteudo", grupo("Conteúdo e privacidade")));
        v.push(keyed(
            "adulto",
            opcao(
                "Mostrar conteúdo adulto",
                "Desligado, canais e títulos adultos das listas ficam escondidos.",
                ToggleSwitch::new()
                    .min_width(0.0)
                    .is_on(self.dados.mostrar_adulto)
                    .automation_name("Mostrar conteúdo adulto")
                    .on_content("")
                    .off_content("")
                    .on_toggled(e.callback(|s: bool| Message::Acao(Acao::Adulto(s))))
                    .into(),
            ),
        ));
        v.push(keyed(
            "historico",
            opcao(
                "Histórico",
                "Apaga “Continuar assistindo”, os últimos canais e as fontes lembradas. Os favoritos ficam.",
                Button::new()
                    .is_enabled(!self.dados.continuar.is_empty() || self.dados.ultimo_canal.is_some())
                    .on_click(ao(e, Acao::LimparHistorico))
                    .content("Limpar")
                    .into(),
            ),
        ));
        v.push(keyed("atualizacao", grupo("Atualização do app")));
        let (situacao, botao) = self.situacao_da_versao();
        v.push(keyed(
            "versao",
            opcao(
                concat!("SharkTV ", env!("CARGO_PKG_VERSION")),
                &situacao,
                match botao {
                    Some((nome, acao)) => Button::new().on_click(ao(e, acao)).content(nome).into(),
                    None => Button::new().is_enabled(false).content("Procurar agora").into(),
                },
            ),
        ));
        let (nome, detalhe) = if atualizacao::instalado() {
            ("Atualizar sozinho", atualizacao::explicacao())
        } else {
            ("Avisar de versão nova", "Consulta o GitHub ao abrir e uma vez por dia")
        };
        v.push(keyed(
            "procurar",
            opcao(
                nome,
                detalhe,
                ToggleSwitch::new()
                    .min_width(0.0)
                    .is_on(self.dados.procurar_versao)
                    .automation_name(nome)
                    .on_content("")
                    .off_content("")
                    .on_toggled(e.callback(|s: bool| Message::Acao(Acao::AvisarVersao(s))))
                    .into(),
            ),
        ));
        v.push(keyed(
            "creditos",
            texto(
                "Notas: informações cedidas pelo IMDb (https://www.imdb.com), usadas com permissão. Sinopses: este produto usa a API do TMDB, mas não é endossado nem certificado pelo TMDB. Aberturas: TheIntroDB e IntroDB. Placares: ESPN.",
                LEGENDA,
            )
            .foreground(c.fraco)
            .text_wrapping(TextWrapping::Wrap),
        ));
        ScrollView::new()
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .content(
                StackPanel::new()
                    .spacing(8.0)
                    .max_width(1000.0)
                    .margin(Thickness::new(MARGEM, 20.0, MARGEM, 28.0))
                    .keyed_children(v),
            )
            .into()
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn saidas_de_som() {
        let s = |id: &str| Saida {
            id: id.into(),
            nome: format!("Fone {id}"),
        };
        let ligadas = [s("a"), s("b")];
        let (v, i) = opcoes_de_som(&ligadas, None);
        assert_eq!((v.len(), i, &v[0].1), (3, 0, &None));
        let (v, i) = opcoes_de_som(&ligadas, Some(&s("b")));
        assert_eq!((v.len(), &v[i]), (3, &("Fone b".into(), Some(s("b")))));
        let (v, i) = opcoes_de_som(&ligadas, Some(&s("c")));
        assert_eq!((v.len(), &v[i]), (4, &("Fone c (desconectada)".into(), Some(s("c")))));
    }

    #[test]
    fn link_nao_mostra_senha() {
        assert_eq!(servidor("http://ex.com:80/get.php?username=u&password=p"), "ex.com:80");
        assert_eq!(servidor("https://u:p@ex.com/l.m3u"), "ex.com");
    }

    #[test]
    fn formulario_confere_os_campos() {
        let f = |tipo, a: &str, b: &str| {
            Formulario {
                tipo,
                primeiro: a.into(),
                segundo: b.into(),
            }
            .lista()
        };
        assert!(f(0, "", "").is_none());
        assert!(f(0, "https://x/", "").is_some());
        assert!(f(0, "https://x/", "y").is_none());
        assert!(f(1, "x", "").is_none());
        assert!(matches!(f(2, "C:/a/minha.m3u", ""), Some(Lista::Arquivo { nome, .. }) if nome == "minha"));
    }
}
