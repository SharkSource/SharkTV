//! Addons do Stremio na interface: a consulta de cada título, as legendas e a seção dos Ajustes.

use super::ajustes::servidor;
use super::tema::*;
use super::tocador::{Controle, Item};
use super::{Acao, Conteudo, Enviar, Janela, Message, ao};
use nucleo::addons::{self, Addon, Oferta, Resposta};
use nucleo::formato::Fonte;
use nucleo::player::Fase;
use nucleo::torrent::eh_torrent;
use nucleo::{legendas, rede};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use windows_reactor::*;

/// Quanto o vídeo espera pelos addons. O que chegar depois entra no menu de fontes.
const ESPERA: Duration = Duration::from_secs(5);
const POR_IDIOMA: usize = 10;

#[derive(Default)]
pub struct Consulta {
    pub resposta: Resposta,
    faltam: usize,
}

/// Um vídeo pedido enquanto os addons ainda respondem.
struct Espera {
    detalhe: u32,
    episodio: Option<(u16, u16)>,
    continuar: bool,
    _prazo: ComponentTimer,
}

#[derive(Default)]
pub struct Addons {
    /// Pelo código do título ou episódio.
    consultas: HashMap<String, Consulta>,
    espera: Option<Espera>,
    /// Link sendo colado nos Ajustes.
    pub link: String,
    pub lendo: bool,
    pub erro: Option<String>,
}

impl Addons {
    pub fn esperando(&self) -> bool {
        self.espera.is_some()
    }

    /// Mudou o que está ligado: as respostas antigas não servem.
    pub fn esquecer(&mut self) {
        self.consultas.clear();
    }
}

impl Janela {
    pub(super) fn addons_ligados(&self) -> impl Iterator<Item = &Addon> {
        let adulto = self.dados.mostrar_adulto;
        self.dados
            .addons
            .iter()
            .filter(move |a| a.ligado && (adulto || !a.adulto))
    }

    /// Tipo e código do título aberto, como os addons conhecem.
    fn codigo_do_addon(&self, episodio: Option<(u16, u16)>) -> Option<(&'static str, String)> {
        let d = self.detalhe.as_ref()?;
        let imdb = d.info.imdb.as_ref()?;
        match (d.capa.tipo.eh_serie(), episodio) {
            (false, _) => Some(("movie", imdb.clone())),
            (true, Some((t, n))) => Some(("series", format!("{imdb}:{t}:{n}"))),
            (true, None) => None,
        }
    }

    /// Pergunta aos addons, uma vez por título ou episódio.
    pub(super) fn consultar_addons(&mut self, episodio: Option<(u16, u16)>, context: &ComponentContext<Self>) {
        let Some((tipo, id)) = self.codigo_do_addon(episodio) else {
            return;
        };
        if self.addons.consultas.contains_key(&id) {
            return;
        }
        let quais: Vec<Addon> = self
            .addons_ligados()
            .filter(|a| a.atende("stream", tipo, &id) || a.atende("subtitles", tipo, &id))
            .cloned()
            .collect();
        let consulta = Consulta {
            faltam: quais.len(),
            ..Consulta::default()
        };
        self.addons.consultas.insert(id.clone(), consulta);
        for a in quais {
            let id = id.clone();
            context.spawn_background(move |_| {
                let r = a.buscar(tipo, &id);
                Message::DoAddon(id, r)
            });
        }
    }

    /// Adianta a consulta do que o botão de assistir vai tocar.
    pub(super) fn preparar_addons(&mut self, context: &ComponentContext<Self>) {
        let pronto = |d: &super::Detalhe| matches!(d.conteudo, Some(Ok(_)));
        if self.detalhe.as_ref().is_some_and(pronto) && self.player.is_none() && self.addons_ligados().next().is_some()
        {
            let (episodio, _) = self.proximo_episodio();
            self.consultar_addons(episodio, context);
        }
        self.tentar_espera(context);
    }

    /// Falta resposta que possa mudar a fonte escolhida?
    fn falta_resposta(&self, episodio: Option<(u16, u16)>) -> bool {
        let Some(d) = &self.detalhe else { return false };
        if !self.addons_ligados().any(|a| a.oferece().contains(&"Vídeos")) {
            return false;
        }
        match self.codigo_do_addon(episodio) {
            Some((_, id)) => self.addons.consultas.get(&id).is_some_and(|c| c.faltam > 0),
            None => !d.completo,
        }
    }

    pub(super) fn tocar_titulo(
        &mut self,
        episodio: Option<(u16, u16)>,
        continuar: bool,
        context: &ComponentContext<Self>,
    ) {
        let Some(d) = &self.detalhe else { return };
        // Sem número, uma série começa pelo primeiro episódio.
        let episodio = episodio.or(match &d.conteudo {
            Some(Ok(c)) => match &**c {
                Conteudo::Serie(e) => e.first().map(|e| (e.temporada, e.numero)),
                Conteudo::Filme(_) => None,
            },
            _ => None,
        });
        let detalhe = d.id;
        self.consultar_addons(episodio, context);
        if self.falta_resposta(episodio) {
            self.addons.espera = Some(Espera {
                detalhe,
                episodio,
                continuar,
                _prazo: context.set_timeout(ESPERA, Message::PrazoDosAddons),
            });
            return;
        }
        self.addons.espera = None;
        self.comecar_titulo(episodio, continuar, context);
    }

    fn tentar_espera(&mut self, context: &ComponentContext<Self>) {
        if let Some(e) = &self.addons.espera {
            // O código pode ter chegado só agora.
            let episodio = e.episodio;
            self.consultar_addons(episodio, context);
            if !self.falta_resposta(episodio) {
                self.parar_de_esperar(context);
            }
        }
    }

    /// Toca com o que já chegou, se a página do título ainda é a mesma.
    pub(super) fn parar_de_esperar(&mut self, context: &ComponentContext<Self>) {
        if let Some(e) = self.addons.espera.take()
            && self.detalhe.as_ref().is_some_and(|d| d.id == e.detalhe)
        {
            self.comecar_titulo(e.episodio, e.continuar, context);
        }
    }

    /// As fontes da lista com as dos addons, na ordem em que devem ser tentadas.
    pub(super) fn com_addons(
        &self,
        da_lista: Vec<Fonte>,
        versao: &str,
        episodio: Option<(u16, u16)>,
    ) -> (Vec<Fonte>, Option<String>) {
        let Some((_, id)) = self.codigo_do_addon(episodio) else {
            return (da_lista, None);
        };
        let extras = self.addons.consultas.get(&id).map(|c| c.resposta.fontes.clone());
        let v = addons::ordenar(da_lista, extras.unwrap_or_default(), versao, self.dados.altura_maxima);
        (v, Some(id))
    }

    pub(super) fn addon_respondeu(&mut self, id: String, r: Resposta, context: &ComponentContext<Self>) {
        let Some(c) = self.addons.consultas.get_mut(&id) else {
            return;
        };
        c.faltam = c.faltam.saturating_sub(1);
        c.resposta.juntar(r);
        if let Some(t) = self.player.as_mut().filter(|t| t.codigo.as_ref() == Some(&id)) {
            // As que já estão tocando não mudam de lugar.
            let novas = c
                .resposta
                .fontes
                .iter()
                .filter(|f| !t.fontes.iter().any(|x| x.url == f.url));
            let versao = t.versao(t.estado.fonte);
            let novas = addons::ordenar(Vec::new(), novas.cloned().collect(), &versao, self.dados.altura_maxima);
            let antes = t.fontes.len();
            t.fontes.extend(novas);
            if t.estado.fase == Fase::Erro && t.fontes.len() > antes {
                let inicio = t.estado.posicao;
                self.reproduzir(antes, inicio);
            }
        }
        self.tentar_espera(context);
    }

    /// As legendas dos addons para o que está tocando.
    pub(super) fn ofertas(&self) -> &[Oferta] {
        let t = self.player.as_ref().filter(|t| matches!(t.item, Item::Titulo { .. }));
        let c = t.and_then(|t| self.addons.consultas.get(t.codigo.as_ref()?));
        c.map_or(&[], |c| &c.resposta.legendas)
    }

    pub(super) fn submenu_dos_addons(&self, acoes: &mut Vec<Controle>) -> Option<MenuItem> {
        let grupos = addons::por_idioma(self.ofertas(), POR_IDIOMA);
        if grupos.is_empty() {
            return None;
        }
        let itens = grupos.into_iter().map(|(idioma, v)| {
            let opcoes = (1..).zip(v).map(|(i, o)| {
                acoes.push(Controle::LegendaDoAddon(format!("{idioma} {i}"), o.url));
                MenuItem::item(acoes.len() - 1, format!("{idioma} {i}"))
            });
            let opcoes: Vec<_> = opcoes.collect();
            MenuItem::submenu(format!("idioma {idioma}"), idioma, opcoes)
        });
        let itens: Vec<_> = itens.collect();
        Some(MenuItem::submenu("addons", marcada("Dos addons", false), itens))
    }

    pub(super) fn baixar_legenda(&mut self, nome: String, url: String, context: &ComponentContext<Self>) {
        let Some(t) = &self.player else { return };
        let (vez, episodio) = (t.vez, t.episodio());
        context.spawn_background(move |_| {
            let r = rede::bytes_curtos(&url, Duration::from_secs(20)).and_then(|b| legendas::abrir(&b, episodio));
            Message::Falas(vez, nome, r.map_err(|e| e.to_string()))
        });
    }

    /// Nada tocou, mas ainda há torrents que o usuário não aceitou nem recusou.
    pub(super) fn sobrou_torrent(&mut self) {
        let aceitou = self.dados.usar_torrent;
        if let Some(t) = self.player.as_mut().filter(|t| !aceitou && !t.recusou) {
            let i = t.fontes.iter().position(|f| eh_torrent(&f.url));
            t.pergunta = i.map(|i| (i, t.estado.posicao));
        }
    }

    pub(super) fn responder_torrent(&mut self, sim: bool) {
        let Some(t) = &mut self.player else { return };
        let Some((i, inicio)) = t.pergunta.take() else { return };
        if sim {
            self.mudar_dados(|d| d.usar_torrent = true);
            return self.reproduzir(i, inicio);
        }
        t.recusou = true;
        match t.estado.fase {
            // Estava escolhendo a primeira: fica com o que não é torrent.
            Fase::Parado => match t.fontes.iter().position(|f| !eh_torrent(&f.url)) {
                Some(i) => self.reproduzir(i, inicio),
                None => self.fechar_player(),
            },
            Fase::Erro => {}
            _ => t.player.pausar(false),
        }
    }

    pub(super) fn pergunta_do_torrent(e: &Enviar) -> View {
        let botao = |nome: &str, sim| {
            Button::new()
                .on_click(ao(e, Acao::Player(Controle::Torrent(sim))))
                .content(nome)
        };
        Border::new()
            .background(Color::argb(0xf2, 0x1c, 0x1c, 0x1c))
            .corner_radius(CANTO)
            .padding(24.0)
            .max_width(520.0)
            .margin(16.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .content(StackPanel::new().spacing(16.0).children((
                texto("Este vídeo vem por torrent", SUBTITULO)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(BRANCO),
                texto(
                    "O seu computador se conecta a outras pessoas que têm o vídeo. Elas podem ver o seu endereço IP, e uma parte do que você baixa é enviada a elas enquanto o vídeo está aberto. O arquivo temporário é apagado ao fechar.\n\nVocê é responsável por ter direito ao que assiste. Esta pergunta só aparece uma vez.",
                    CORPO,
                )
                .foreground(Color::rgb(0xe0, 0xe0, 0xe0))
                .text_wrapping(TextWrapping::Wrap),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        botao("Assistir por torrent", true).style(ButtonStyle::Accent),
                        botao("Agora não", false),
                    )),
            )))
            .into()
    }

    pub(super) fn ler_addon(&mut self, context: &ComponentContext<Self>) {
        let link = self.addons.link.trim().to_string();
        if link.is_empty() || self.addons.lendo {
            return;
        }
        (self.addons.lendo, self.addons.erro) = (true, None);
        context.spawn_background(move |_| Message::AddonLido(addons::ler(&link).map_err(|e| e.to_string())));
    }

    pub(super) fn addon_lido(&mut self, r: std::result::Result<Addon, String>, context: &ComponentContext<Self>) {
        self.addons.lendo = false;
        match r {
            Ok(a) => {
                self.addons.link.clear();
                self.addons.esquecer();
                self.recado(format!("“{}” adicionado aos addons.", a.nome));
                let canais = a.tem_canais();
                self.mudar_dados(|d| match d.addons.iter_mut().find(|x| x.url == a.url) {
                    Some(x) => *x = a,
                    None => d.addons.push(a),
                });
                if canais {
                    self.carregar(context);
                }
            }
            Err(e) => self.addons.erro = Some(format!("Não deu certo: {e}.")),
        }
    }

    pub(super) fn ligar_addon(&mut self, i: usize, sim: bool, context: &ComponentContext<Self>) {
        if self.dados.addons.get(i).is_some_and(|a| a.ligado != sim) {
            self.addons.esquecer();
            self.mudar_dados(|d| d.addons[i].ligado = sim);
            self.refazer_canais(&self.dados.addons[i].clone(), context);
        }
    }

    pub(super) fn remover_addon(&mut self, i: usize, context: &ComponentContext<Self>) {
        if let Some(a) = self.dados.addons.get(i).cloned() {
            self.addons.esquecer();
            self.mudar_dados(|d| _ = d.addons.remove(i));
            self.refazer_canais(&a, context);
        }
    }

    /// Tira na hora os canais do addon; se ele continuar ligado, voltam com os outros.
    fn refazer_canais(&mut self, a: &Addon, context: &ComponentContext<Self>) {
        if !a.tem_canais() {
            return;
        }
        for c in Rc::make_mut(&mut self.canais) {
            c.fontes.retain(|f| f.addon.as_ref() != Some(&a.nome));
        }
        Rc::make_mut(&mut self.canais).retain(|c| !c.fontes.is_empty());
        self.carregar(context);
    }

    /// Há uma lista, ou um addon que faz o papel de uma.
    pub(super) fn tem_lista(&self) -> bool {
        !self.dados.listas.is_empty() || self.dados.addons.iter().any(|a| a.ligado && a.tem_canais())
    }

    pub(super) fn ajustes_dos_addons(&self, c: &Cores, e: &Enviar) -> Vec<KeyedView> {
        let mut v: Vec<_> = self
            .dados
            .addons
            .iter()
            .enumerate()
            .map(|(i, a)| self.um_addon(i, a, c, e))
            .collect();
        let situacao = match (&self.addons.erro, self.addons.lendo) {
            (_, true) => "Conferindo o addon…",
            (Some(e), _) => e,
            _ => {
                "Cole o link que termina em manifest.json. Só adicione addons em que você confia: cada um recebe o código dos filmes, séries e canais que você abre, e o que ele entrega é responsabilidade de quem o mantém."
            }
        };
        v.push(keyed(
            "addon-novo",
            cartao().padding(Thickness::xy(16.0, 12.0)).content(
                StackPanel::new().spacing(12.0).children((
                    texto("Adicionar addon do Stremio", CORPO),
                    texto(situacao, LEGENDA)
                        .foreground(c.fraco)
                        .text_wrapping(TextWrapping::Wrap),
                    Grid::new()
                        .column_spacing(8.0)
                        .columns([GridLength::STAR, GridLength::Auto])
                        .children((
                            TextBox::new()
                                .automation_name("Link do addon")
                                .placeholder_text("https://…/manifest.json")
                                .text(&self.addons.link)
                                .on_text_changed(
                                    e.callback(|t: Rc<str>| Message::Acao(Acao::LinkDoAddon(t.to_string()))),
                                ),
                            Button::new()
                                .grid_column(1)
                                .is_enabled(!self.addons.lendo && !self.addons.link.trim().is_empty())
                                .on_click(ao(e, Acao::AdicionarAddon))
                                .content("Adicionar"),
                        )),
                )),
            ),
        ));
        v
    }

    fn um_addon(&self, i: usize, a: &Addon, c: &Cores, e: &Enviar) -> KeyedView {
        let detalhe = if a.adulto && !self.dados.mostrar_adulto {
            "Adulto: só é usado com o conteúdo adulto à mostra".into()
        } else {
            format!("{} · {}", a.oferece().join(", "), servidor(&a.url))
        };
        keyed(
            format!("addon {}", nucleo::dados::resumo(&a.url)),
            cartao().padding(Thickness::xy(16.0, 12.0)).content(
                Grid::new()
                    .column_spacing(12.0)
                    .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                    .children((
                        StackPanel::new()
                            .spacing(2.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((linha(&a.nome, CORPO), linha(detalhe, LEGENDA).foreground(c.fraco))),
                        ToggleSwitch::new()
                            .grid_column(1)
                            .min_width(0.0)
                            .is_on(a.ligado)
                            .automation_name(format!("Usar o addon {}", a.nome))
                            .on_content("")
                            .off_content("")
                            .on_toggled(e.callback(move |s: bool| Message::Acao(Acao::LigarAddon(i, s)))),
                        Grid::new().grid_column(2).children((botao_icone(
                            glifo::APAGAR,
                            &format!("Remover o addon {}", a.nome),
                            ao(e, Acao::RemoverAddon(i)),
                        ),)),
                    )),
            ),
        )
    }
}
