//! O player na janela: vídeo com controles por cima e barra das rádios.

use super::apoio::{Dormir, MEIO_SEGUNDO, Quanto};
use super::cartoes::{Capa, logo};
use super::tema::*;
use super::{Acao, Enviar, Janela, Message, ao, duracao};
use crate::midia::{Botao, Midia};
use crate::sistema;
use nucleo::biblioteca::Conteudo;
use nucleo::dados::{Favorito, Grupo, Legenda, Progresso};
use nucleo::formato::catalogo::Radio;
use nucleo::formato::{Canal, Fonte, qualidade};
use nucleo::player::{Estado, Fase, Pedido, Player, SEGUNDO, Tela, Tempo};
use nucleo::torrent::eh_torrent;
use nucleo::trechos::Trecho;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_reactor::*;

const DESCANSO: Duration = Duration::from_secs(3);
const TIQUE: Duration = Duration::from_secs(1);
const GUARDAR: Duration = Duration::from_secs(15);
/// Espera a barra de tempo parar de ser arrastada.
const ARRASTE: Duration = Duration::from_millis(250);
const LINHA_CANAL: f64 = 60.0;
const VELOCIDADES: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
/// Altura da letra da legenda em relação à da janela.
const LETRAS: [f64; 4] = [0.034, 0.044, 0.056, 0.07];
pub const TAMANHOS: [&str; 4] = ["Pequena", "Média", "Grande", "Muito grande"];
pub const CORES: [&str; 4] = ["Branca", "Amarela", "Ciano", "Verde"];
const TINTAS: [Color; 4] = [
    BRANCO,
    Color::rgb(0xff, 0xe9, 0x3b),
    Color::rgb(0x5c, 0xe8, 0xff),
    Color::rgb(0x7d, 0xf2, 0x7d),
];

/// O que está tocando.
pub enum Item {
    Canal(Canal),
    Radio(Radio),
    Titulo {
        capa: Capa,
        episodio: Option<(u16, u16)>,
        fontes: Vec<Fonte>,
    },
    /// Gravação ou outro vídeo do computador.
    Arquivo {
        nome: String,
        caminho: PathBuf,
    },
}

#[derive(Clone)]
pub enum Controle {
    /// Resposta à pergunta sobre torrents.
    Torrent(bool),
    /// Nome e endereço.
    LegendaDoAddon(String, String),
    Pausar,
    /// Pausado ou não, como pedem as teclas de mídia.
    Pausa(bool),
    Velocidade(f64),
    Preencher,
    Legenda(Option<u32>),
    Aparencia(Legenda),
    Cheia,
    /// Esc: sai da tela cheia ou fecha.
    Sair,
    Fechar,
    Lista,
    Mudo,
    Volume(f64),
    Aumentar(i32),
    Posicao(f64),
    Avancar(i32),
    /// Canal ou episódio seguinte (1) ou anterior (-1).
    Vizinho(i32),
    Audio(u32),
    Fonte(usize),
    Repetir,
    /// Ponto da janela do canal ao vivo, de 0 a 1.
    Rever(f64),
    AoVivo,
    /// O canal visto antes deste.
    Ultimo,
    Janelinha,
    /// Minutos até desligar.
    Dormir(Option<u64>),
    DormirNoFim,
    Gravar(Quanto),
    /// Grava ou deixa de gravar todos os episódios do programa de agora.
    Seguir(bool),
    /// O começo e, na segunda vez, o fim da abertura.
    MarcarAbertura,
    CancelarMarca,
    ApagarMarca,
    PularTrecho,
    AbrirLegenda,
    FecharErro,
    /// Soma ao atraso da legenda; zero volta ao normal.
    AtrasarLegenda(Tempo),
}

pub struct Tocador {
    pub player: Player,
    /// Ausente nas rádios.
    pub tela: Option<Arc<Tela>>,
    pub cheia: bool,
    /// Corta as bordas em vez de mostrar faixas pretas.
    pub preenche: bool,
    pub id: u32,
    pub painel: ElementRef<SwapChainPanel>,
    pub foco: ElementRef<Button>,
    pub item: Item,
    pub fontes: Vec<Fonte>,
    pub estado: Estado,
    pub visiveis: bool,
    pub lista: bool,
    /// Ponto escolhido na barra, ainda não pedido ao player.
    pub alvo: Option<f64>,
    pub mudo: bool,
    pub esconder: Option<ComponentTimer>,
    pub tique: Option<ComponentTimer>,
    pub guardar: Option<ComponentTimer>,
    pub pular: Option<ComponentTimer>,
    /// Janelinha por cima das outras.
    pub pequena: bool,
    /// Muda a cada vídeo ou canal; descarta respostas atrasadas.
    pub vez: u32,
    /// Os das bases da internet, sem a marca do usuário.
    pub da_base: Vec<Trecho>,
    pub trechos: Vec<Trecho>,
    /// Começo da abertura que está sendo marcada.
    pub marcando: Option<f64>,
    /// Recado curto sobre o vídeo.
    pub nota: Option<String>,
    pub some_nota: Option<ComponentTimer>,
    /// Os códigos já consultados para achar os trechos.
    pub codigos: Option<(Option<u32>, Option<String>)>,
    /// O trecho em que o vídeo está.
    pub trecho: Option<usize>,
    pub desde_trecho: Option<Instant>,
    /// Os que já foram pulados sozinhos.
    pub pulados: Vec<usize>,
    pub fronteira: Option<ComponentTimer>,
    /// Segundos até o próximo episódio.
    pub contagem: Option<u8>,
    pub passo: Option<ComponentTimer>,
    /// A fonte da última conferência.
    pub em_uso: usize,
    pub provada: Option<ComponentTimer>,
    pub erro_legenda: Option<String>,
    /// Fonte por torrent que espera o aceite do usuário, e de onde ela começa.
    pub pergunta: Option<(usize, Tempo)>,
    pub recusou: bool,
    /// Do título ou episódio, como os addons conhecem.
    pub codigo: Option<String>,
    /// Quantas fontes o player recebeu; as que chegaram depois só tocam se escolhidas.
    pub entregues: usize,
}

pub fn tecla(k: VirtualKey) -> Option<Controle> {
    Some(match k {
        VirtualKey::SPACE | VirtualKey::K => Controle::Pausar,
        VirtualKey::F | VirtualKey(0x7a) => Controle::Cheia,
        VirtualKey::ESCAPE => Controle::Sair,
        VirtualKey::LEFT => Controle::Avancar(-10),
        VirtualKey::RIGHT => Controle::Avancar(10),
        VirtualKey::UP => Controle::Aumentar(5),
        VirtualKey::DOWN => Controle::Aumentar(-5),
        VirtualKey::PAGE_UP => Controle::Vizinho(1),
        VirtualKey::PAGE_DOWN => Controle::Vizinho(-1),
        VirtualKey::M => Controle::Mudo,
        VirtualKey::BACK => Controle::Ultimo,
        VirtualKey::I => Controle::Janelinha,
        VirtualKey::S => Controle::PularTrecho,
        VirtualKey::A => Controle::MarcarAbertura,
        VirtualKey::G => Controle::AtrasarLegenda(-MEIO_SEGUNDO),
        VirtualKey::H => Controle::AtrasarLegenda(MEIO_SEGUNDO),
        _ => return None,
    })
}

pub fn do_botao(b: Botao) -> Controle {
    match b {
        Botao::Tocar => Controle::Pausa(false),
        Botao::Pausar => Controle::Pausa(true),
        Botao::Parar => Controle::Fechar,
        Botao::Anterior => Controle::Vizinho(-1),
        Botao::Proximo => Controle::Vizinho(1),
    }
}

fn resolucao((l, a): (u32, u32)) -> Option<String> {
    let n = qualidade(l, a);
    (n > 0).then(|| format!("{n}p"))
}

pub fn segundos(t: Tempo) -> f64 {
    t as f64 / SEGUNDO as f64
}

impl Tocador {
    pub fn posicao(&self) -> f64 {
        self.alvo.unwrap_or_else(|| segundos(self.estado.posicao))
    }

    pub fn episodio(&self) -> Option<(u16, u16)> {
        match &self.item {
            Item::Titulo { episodio, .. } => *episodio,
            _ => None,
        }
    }

    /// Dublado ou legendado, conforme a fonte em uso.
    pub fn versao(&self, fonte: usize) -> String {
        let f = self.fontes.get(fonte).filter(|f| f.addon.is_none());
        // Tocando a de um addon, continua valendo a escolha feita na página.
        let f = f.or_else(|| self.fontes.iter().find(|f| f.addon.is_none()));
        f.and_then(|f| f.nome.clone()).unwrap_or_default()
    }

    /// `1080p · fonte 1 de 2`.
    fn sinal(&self) -> String {
        let fonte =
            (self.fontes.len() > 1).then(|| format!("fonte {} de {}", self.estado.fonte + 1, self.fontes.len()));
        [resolucao(self.estado.imagem), fonte]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// Nome e capa do que está tocando; um arquivo não vai para os favoritos.
    pub fn favorito(&self) -> Favorito {
        let (grupo, nome, ano, capa) = match &self.item {
            Item::Canal(c) => (Grupo::Canal, &c.nome, "", &c.logo),
            Item::Radio(r) => (Grupo::Radio, &r.nome, "", &r.logo),
            Item::Titulo { capa, .. } => (Grupo::Titulo(capa.tipo), &capa.nome, capa.ano.as_str(), &capa.imagem),
            Item::Arquivo { nome, .. } => (Grupo::Canal, nome, "", &None),
        };
        Favorito {
            grupo,
            nome: nome.clone(),
            ano: ano.into(),
            capa: capa.clone(),
        }
    }
}

impl Janela {
    pub(super) fn tocar(&mut self, item: Item, inicio: Tempo, context: &ComponentContext<Self>) {
        let com_tela = !matches!(item, Item::Radio(_));
        let fontes = Self::fontes_de(&item);
        if fontes.is_empty() {
            return self.avisar("Este vídeo usa um formato protegido que o SharkTV ainda não abre.".into());
        }
        let primeira = self.fonte_inicial(&item, &fontes);
        self.salvar_ponto();
        let sono = self.dormir;
        // Trocar de canal reaproveita a tela; passar de rádio para vídeo começa outro player.
        if self.player.as_ref().is_none_or(|p| p.tela.is_some() != com_tela) {
            self.fechar_player();
            let tela = match com_tela.then(Tela::nova).transpose() {
                Ok(t) => t.map(Arc::new),
                Err(e) => return self.avisar(format!("A placa de vídeo não abriu a tela: {e}.")),
            };
            let envio = context.completion();
            self.pedidos += 1;
            self.player = Some(Tocador {
                player: Player::novo(tela.clone(), move || _ = envio.clone().complete(Message::Player)),
                tela,
                cheia: false,
                preenche: false,
                id: self.pedidos,
                painel: ElementRef::new(),
                foco: ElementRef::new(),
                item,
                fontes: Vec::new(),
                estado: Estado::default(),
                visiveis: true,
                lista: false,
                alvo: None,
                mudo: false,
                esconder: None,
                tique: None,
                guardar: None,
                pular: None,
                pequena: false,
                vez: 0,
                da_base: Vec::new(),
                trechos: Vec::new(),
                marcando: None,
                nota: None,
                some_nota: None,
                codigos: None,
                trecho: None,
                desde_trecho: None,
                pulados: Vec::new(),
                fronteira: None,
                contagem: None,
                passo: None,
                em_uso: 0,
                provada: None,
                erro_legenda: None,
                codigo: None,
                pergunta: None,
                recusou: false,
                entregues: 0,
            });
            // Trocar de rádio para vídeo não desliga o timer.
            self.programar_sono(sono, context);
        } else if let Some(t) = &mut self.player {
            t.item = item;
        }
        let volume = f32::from(self.dados.volume) / 100.0;
        self.pedidos += 1;
        if let Some(t) = &mut self.player {
            t.vez = self.pedidos;
            t.fontes = fontes;
            (t.alvo, t.codigo, t.recusou) = (None, None, false);
            (t.da_base, t.trechos, t.pulados) = (Vec::new(), Vec::new(), Vec::new());
            (t.marcando, t.nota) = (None, None);
            (t.codigos, t.trecho, t.desde_trecho) = (None, None, None);
            (t.fronteira, t.passo, t.provada) = (None, None, None);
            (t.contagem, t.erro_legenda) = (None, None);
            t.player.volume(if t.mudo { 0.0 } else { volume });
            t.player.com_legenda(self.dados.legenda.ligada);
        }
        self.reproduzir(primeira, inicio);
        if let Some(t) = &mut self.player {
            let titulo = matches!(t.item, Item::Titulo { .. });
            t.guardar = titulo.then(|| context.set_timeout(GUARDAR, Message::Guardar));
        }
        self.buscar_trechos(context);
        self.mostrar_midia(context);
        self.mostrar_controles(context);
    }

    pub(super) fn reproduzir(&mut self, primeira: usize, inicio: Tempo) {
        let minutos = Tempo::from(self.dados.rever_canal);
        let aceitou = self.dados.usar_torrent;
        if let Some(t) = &mut self.player {
            t.pergunta = None;
            if !aceitou && t.fontes.get(primeira).is_some_and(|f| eh_torrent(&f.url)) {
                t.player.parar();
                t.estado = t.player.estado();
                t.pergunta = Some((primeira, inicio));
                (t.em_uso, t.provada, t.entregues) = (primeira, None, 0);
                return;
            }
            // Sem o aceite, um torrent não entra nem como reserva; o lugar dele fica vazio.
            let fontes = t.fontes.iter().map(|f| match eh_torrent(&f.url) && !aceitou {
                true => Fonte::default(),
                false => f.clone(),
            });
            t.player.tocar(Pedido {
                fontes: fontes.collect(),
                primeira,
                inicio,
                altura_maxima: self.dados.altura_maxima,
                canal: matches!(t.item, Item::Canal(_)).then_some(minutos * 60 * SEGUNDO),
            });
            t.estado = t.player.estado();
            (t.em_uso, t.provada, t.entregues) = (primeira, None, t.fontes.len());
        }
    }

    /// Nome e capa no painel de mídia do Windows. Sem ele, o app toca do mesmo jeito.
    fn mostrar_midia(&mut self, context: &ComponentContext<Self>) {
        if self.midia.is_none() {
            let envio = context.completion();
            self.midia = Midia::nova(self.janela, move |b| _ = envio.clone().complete(Message::Midia(b))).ok();
        }
        let (Some(m), Some(t)) = (&self.midia, &self.player) else {
            return;
        };
        let f = t.favorito();
        let detalhe = match &t.item {
            Item::Canal(c) => self
                .guia
                .agora(&c.nome, sistema::agora())
                .0
                .map_or(c.categoria.clone(), |p| p.2.clone()),
            Item::Radio(_) => "Rádio".into(),
            Item::Arquivo { .. } => "Gravação".into(),
            Item::Titulo { episodio, capa, .. } => {
                episodio.map_or(capa.ano.clone(), |(t, n)| format!("Temporada {t}, episódio {n}"))
            }
        };
        let vizinhos = self.vizinho(1).is_some() || self.vizinho(-1).is_some();
        _ = m.mostrar(&f.nome, &detalhe, f.capa.as_deref(), t.tela.is_some(), vizinhos);
    }

    /// Repete no painel do Windows se está tocando ou pausado.
    fn acertar_midia(&self) {
        if let (Some(m), Some(t)) = (&self.midia, &self.player) {
            m.tocando(!matches!(t.player.estado().fase, Fase::Pausado | Fase::Erro));
        }
    }

    pub(super) fn comecar_titulo(&mut self, ep: Option<(u16, u16)>, continuar: bool, context: &ComponentContext<Self>) {
        let Some(d) = &self.detalhe else { return };
        let Some(Ok(conteudo)) = &d.conteudo else { return };
        let (versoes, episodio) = match &**conteudo {
            Conteudo::Filme(v) => (v, None),
            Conteudo::Serie(e) => {
                let Some(e) = ep.map_or(e.first(), |onde| d.episodio(onde)) else {
                    return;
                };
                (&e.versoes, Some((e.temporada, e.numero)))
            }
        };
        let Some(v) = versoes.iter().find(|v| v.nome == d.versao).or(versoes.first()) else {
            return;
        };
        // A versão escolhida vem primeiro; as outras ficam no menu e servem de reserva.
        let fontes = std::iter::once(v)
            .chain(versoes.iter().filter(|x| x.nome != v.nome))
            .flat_map(|v| {
                v.fontes.iter().map(|f| Fonte {
                    nome: Some(v.nome.to_string()),
                    ..f.clone()
                })
            })
            .collect();
        let (fontes, codigo) = self.com_addons(fontes, v.nome, episodio);
        let parou = self
            .dados
            .progresso(d.capa.tipo, &d.capa.nome)
            .filter(|p| continuar && p.episodio == episodio)
            .map_or(0, |p| p.segundos);
        let mut capa = d.capa.clone();
        capa.imagem = capa.imagem.or_else(|| self.fichas.capa(capa.tipo, &capa.nome));
        let item = Item::Titulo { capa, episodio, fontes };
        self.tocar(item, Tempo::from(parou) * SEGUNDO, context);
        if let Some(t) = &mut self.player {
            t.codigo = codigo;
        }
    }

    pub(super) fn fechar_player(&mut self) {
        self.salvar_ponto();
        if let Some(t) = self.player.take() {
            if t.cheia {
                sistema::tela_cheia(self.janela, false);
            }
            if t.pequena {
                sistema::janelinha(self.janela, false);
            }
            (self.dormir, self._dormir) = (None, None);
            if let Some(m) = &self.midia {
                m.fechar();
            }
            self.versao += 1;
        }
    }

    /// Anota onde o filme ou episódio está.
    pub(super) fn salvar_ponto(&mut self) {
        let Some(t) = &self.player else { return };
        let Item::Titulo { capa, episodio, .. } = &t.item else {
            return;
        };
        let e = t.player.estado();
        let Some(d) = e.duracao.filter(|_| e.posicao > 0) else {
            return;
        };
        let p = Progresso {
            titulo: capa.nome.clone(),
            tipo: capa.tipo,
            ano: capa.ano.clone(),
            capa: capa.imagem.clone(),
            episodio: *episodio,
            versao: t.versao(e.fonte),
            segundos: segundos(e.posicao) as u32,
            duracao: segundos(d) as u32,
        };
        self.mudar_dados(|d| d.marcar_progresso(p));
    }

    pub(super) fn guardar_ponto(&mut self, context: &ComponentContext<Self>) {
        self.salvar_ponto();
        if let Some(t) = &mut self.player {
            t.guardar = Some(context.set_timeout(GUARDAR, Message::Guardar));
        }
    }

    pub(super) fn player_mudou(&mut self, context: &ComponentContext<Self>) {
        self.acertar_midia();
        let Some(t) = &mut self.player else { return };
        let antes = t.estado.fase;
        t.estado = t.player.estado();
        let fase = t.estado.fase;
        self.notar_fonte(context);
        if fase == antes {
            return;
        }
        self.acertar_trecho(context);
        if fase == Fase::Erro {
            self.sobrou_torrent();
        }
        match fase {
            Fase::Fim => self.episodio_acabou(context),
            _ => self.mostrar_controles(context),
        }
    }

    pub(super) fn mostrar_controles(&mut self, context: &ComponentContext<Self>) {
        if let Some(t) = &mut self.player
            && t.tela.is_some()
        {
            t.visiveis = true;
            t.estado = t.player.estado();
            t.esconder = Some(context.set_timeout(DESCANSO, Message::Esconder));
            if t.tique.is_none() {
                t.tique = Some(context.set_timeout(TIQUE, Message::Tique));
            }
        }
    }

    pub(super) fn esconder_controles(&mut self) {
        if let Some(t) = &mut self.player {
            // Pausado, com erro ou com a lista aberta, os controles ficam.
            if t.lista
                || t.erro_legenda.is_some()
                || matches!(t.estado.fase, Fase::Pausado | Fase::Erro | Fase::Abrindo)
            {
                return;
            }
            t.visiveis = false;
            t.tique = None;
        }
    }

    /// Só com os controles à vista: sem eles, a janela não é redesenhada.
    pub(super) fn tique(&mut self, context: &ComponentContext<Self>) {
        if let Some(t) = &mut self.player {
            t.estado = t.player.estado();
            // Pausado, um canal ao vivo vai ficando para trás.
            let andando =
                matches!(t.estado.fase, Fase::Tocando | Fase::Carregando | Fase::Abrindo) || t.estado.janela.is_some();
            t.tique = (t.visiveis && andando).then(|| context.set_timeout(TIQUE, Message::Tique));
        }
    }

    pub(super) fn pular(&mut self, context: &ComponentContext<Self>) {
        if let Some(t) = &mut self.player
            && let Some(p) = t.alvo.take()
        {
            t.player.buscar((p * SEGUNDO as f64) as Tempo);
            t.estado.posicao = (p * SEGUNDO as f64) as Tempo;
            if !t.trechos.is_empty() {
                t.fronteira = Some(context.set_timeout(TIQUE, Message::Fronteira));
            }
        }
    }

    /// Canal ou episódio ao lado do atual.
    pub(super) fn vizinho(&self, passo: i32) -> Option<Acao> {
        match &self.player.as_ref()?.item {
            Item::Canal(c) => {
                let v = &self.canais_vistos;
                let todos: Vec<u32>;
                let onde = |v: &[u32]| v.iter().position(|&i| self.canais[i as usize].nome == c.nome);
                let (v, i) = match onde(v) {
                    Some(i) => (&v[..], i),
                    // Aberto por um favorito fora da categoria escolhida.
                    None => {
                        todos = (0..self.canais.len() as u32).collect();
                        let i = onde(&todos)?;
                        (&todos[..], i)
                    }
                };
                let i = (i as i32 + passo).rem_euclid(v.len() as i32) as usize;
                Some(Acao::Assistir(self.canais[v[i] as usize].nome.clone()))
            }
            Item::Titulo { episodio, .. } => {
                let todos = self.detalhe.as_ref()?.todos();
                let i = todos.iter().position(|e| Some((e.temporada, e.numero)) == *episodio)?;
                let e = todos.get(usize::try_from(i as i32 + passo).ok()?)?;
                Some(Acao::TocarTitulo(Some((e.temporada, e.numero)), false))
            }
            Item::Radio(_) | Item::Arquivo { .. } => None,
        }
    }

    pub(super) fn controlar(&mut self, c: Controle, context: &ComponentContext<Self>) {
        let volume = self.dados.volume;
        let Some(t) = &mut self.player else { return };
        match c {
            Controle::Pausar => {
                t.player.pausar(t.estado.fase != Fase::Pausado);
            }
            Controle::Pausa(sim) => t.player.pausar(sim),
            Controle::Velocidade(v) => t.player.velocidade(v),
            Controle::Preencher => {
                t.preenche = !t.preenche;
                t.player.preencher(t.preenche);
            }
            Controle::Legenda(id) => {
                t.player.escolher_legenda(id);
                t.player.com_legenda(id.is_some());
                self.mudar_dados(|d| d.legenda.ligada = id.is_some());
            }
            Controle::Aparencia(l) => self.mudar_dados(|d| d.legenda = l),
            Controle::Cheia if t.pequena => self.trocar_janelinha(),
            Controle::Cheia => {
                t.cheia = !t.cheia;
                sistema::tela_cheia(self.janela, t.cheia);
            }
            Controle::Sair if t.cheia => {
                t.cheia = false;
                sistema::tela_cheia(self.janela, false);
            }
            Controle::Sair if t.pequena => self.trocar_janelinha(),
            Controle::Sair if t.erro_legenda.is_some() => t.erro_legenda = None,
            Controle::Sair if t.lista => t.lista = false,
            Controle::Sair | Controle::Fechar => return self.fechar_player(),
            Controle::Lista => {
                t.lista = !t.lista;
                t.erro_legenda = None;
            }
            Controle::Mudo => {
                t.mudo = !t.mudo;
                t.player.volume(if t.mudo { 0.0 } else { f32::from(volume) / 100.0 });
            }
            Controle::Volume(v) => {
                let v = v.round().clamp(0.0, 100.0) as u8;
                if v != volume || t.mudo {
                    // O controle deslizante também avisa quando o app muda o valor dele.
                    if t.mudo && v == 0 {
                        return;
                    }
                    t.mudo = false;
                    t.player.volume(f32::from(v) / 100.0);
                    self.mudar_dados(|d| d.volume = v);
                }
            }
            Controle::Aumentar(n) => {
                let v = (i32::from(volume) + n).clamp(0, 100);
                return self.controlar(Controle::Volume(f64::from(v)), context);
            }
            Controle::Posicao(p) => {
                if (p - t.posicao()).abs() < 1.5 {
                    return;
                }
                t.alvo = Some(p);
                t.pular = Some(context.set_timeout(ARRASTE, Message::Pular));
            }
            Controle::Avancar(n) => {
                let fim = match (t.estado.duracao, t.janela()) {
                    (Some(d), _) => (0.0, (segundos(d) - 1.0).max(0.0)),
                    (None, Some(j)) => j,
                    _ => return,
                };
                let p = (t.posicao() + f64::from(n)).clamp(fim.0, fim.1);
                t.alvo = Some(p);
                t.pular = Some(context.set_timeout(ARRASTE, Message::Pular));
            }
            Controle::Vizinho(n) => {
                if let Some(a) = self.vizinho(n) {
                    self.versao += 1;
                    self.agir(a, context);
                }
                return;
            }
            Controle::Audio(id) => t.player.escolher_audio(id),
            Controle::Torrent(sim) => return self.responder_torrent(sim),
            Controle::Fonte(i) if !self.dados.usar_torrent && t.fontes.get(i).is_some_and(|f| eh_torrent(&f.url)) => {
                t.pergunta = Some((i, t.estado.duracao.map_or(0, |_| t.player.estado().posicao)));
                t.player.pausar(true);
            }
            Controle::Fonte(_) | Controle::Repetir => {
                let inicio = t.estado.duracao.map_or(0, |_| t.player.estado().posicao);
                let i = if let Controle::Fonte(i) = c { i } else { 0 };
                self.reproduzir(i, inicio);
            }
            Controle::Rever(f) => {
                let Some((a, b)) = t.janela() else { return };
                let p = a + f.clamp(0.0, 1.0) * (b - a);
                if (p - t.posicao()).abs() < 3.0 || (f >= 1.0 && t.atraso().is_none()) {
                    return;
                }
                t.alvo = Some(p);
                t.pular = Some(context.set_timeout(ARRASTE, Message::Pular));
            }
            Controle::AoVivo => {
                t.alvo = None;
                t.player.buscar(Tempo::MAX);
                t.player.pausar(false);
            }
            Controle::Ultimo => {
                let canal = matches!(t.item, Item::Canal(_));
                if let Some(nome) = self.dados.canal_anterior.clone().filter(|_| canal) {
                    self.versao += 1;
                    self.agir(Acao::Assistir(nome), context);
                }
                return;
            }
            Controle::Janelinha => self.trocar_janelinha(),
            Controle::Dormir(m) => {
                let d = m.map(|m| Dormir::Em(Instant::now() + Duration::from_secs(m * 60)));
                self.programar_sono(d, context);
            }
            Controle::DormirNoFim => self.programar_sono(Some(Dormir::FimDoEpisodio), context),
            Controle::Gravar(q) => self.gravar_aberto(q, context),
            Controle::Seguir(sim) => self.seguir_aberto(sim, context),
            Controle::MarcarAbertura => self.marcar_abertura(context),
            Controle::CancelarMarca => t.marcando = None,
            Controle::ApagarMarca => self.apagar_abertura(context),
            Controle::PularTrecho => self.pular_trecho(context),
            Controle::AbrirLegenda => self.abrir_legenda(context),
            Controle::LegendaDoAddon(nome, url) => self.baixar_legenda(nome, url, context),
            Controle::FecharErro => t.erro_legenda = None,
            Controle::AtrasarLegenda(n) => {
                if t.estado.legenda.is_none() {
                    return;
                }
                t.player.atrasar_legenda(if n == 0 { 0 } else { t.estado.atraso + n });
            }
        }
        self.mostrar_controles(context);
    }

    pub(super) fn tela_do_video(&self, t: &Tocador, context: &mut ViewContext<Self>) -> Border {
        let e = context.sender();
        if let Some(tela) = &t.tela {
            let (corrente, painel, foco, envio) = (tela.corrente(), t.painel.clone(), t.foco.clone(), e.clone());
            context.use_effect_guard("video", t.id, move || {
                _ = painel.request_set_swap_chain(corrente, |_| {});
                _ = foco.request_focus();
                painel.observe_surface_metrics(move |m| {
                    if let SwapChainPanelEvent::Metrics {
                        width,
                        height,
                        scale_x,
                        scale_y,
                        ..
                    } = m
                    {
                        let px = |d: f64, e: f32| (d * f64::from(e)).round() as u32;
                        _ = envio.send(Message::Medida(
                            (px(width, scale_x), px(height, scale_y)),
                            (scale_x, scale_y),
                        ));
                    }
                })
            });
        }
        let (ultimo, envio, visiveis) = (Rc::clone(&self.ponteiro), e.clone(), t.visiveis);
        let (janela, pequena) = (self.janela, t.pequena);
        let mut camadas = vec![keyed("painel", SwapChainPanel::new().element_ref(&t.painel))];
        camadas.push(keyed(
            "toque",
            Border::new()
                .background(Color::argb(1, 0, 0, 0))
                .on_pointer_pressed(move |p: PointerEventInfo| {
                    if pequena && p.is_left_button_pressed {
                        sistema::pegar(janela);
                    }
                })
                .on_double_tapped(ao(&e, Acao::Player(Controle::Cheia))),
        ));
        if !t.estado.texto.is_empty() {
            camadas.push(keyed("legenda", self.legenda(t)));
        }
        if let Some(m) = self.meio(t, &e) {
            camadas.push(keyed("meio", m));
        }
        if t.pequena {
            camadas.push(keyed("pequenos", self.controles_pequenos(t, &e)));
        } else {
            camadas.push(keyed("controles", self.controles(t, &e)));
        }
        if let Some(b) = self.botao_de_pular(t, &e) {
            camadas.push(keyed("pular", b));
        }
        if let Some(n) = &t.nota {
            camadas.push(keyed("nota", Self::nota(n, t.pequena)));
        }
        if let Some(p) = self.painel_do_erro(t, &e) {
            camadas.push(keyed("erro-legenda", p));
        }
        if t.lista {
            camadas.push(keyed("lista", self.lista_de_canais(t, &e)));
        }
        Border::new()
            .background(PRETO)
            .on_pointer_moved(move |p: PointerEventInfo| {
                // Mudanças na tela também geram este aviso, com o ponteiro parado.
                let (quando, x, y) = ultimo.get();
                let andou = (p.x - x).abs() + (p.y - y).abs() > 1.0;
                if andou && (!visiveis || quando.is_none_or(|q| q.elapsed() > Duration::from_millis(400))) {
                    ultimo.set((Some(Instant::now()), p.x, p.y));
                    _ = envio.send(Message::Mexeu);
                }
            })
            .content(Grid::new().keyed_children(camadas))
    }

    fn legenda(&self, t: &Tocador) -> Border {
        let l = &self.dados.legenda;
        let letra = (self.altura * LETRAS[usize::from(l.tamanho).min(3)]).max(14.0);
        // Com os controles à vista, a fala sobe para não ficar atrás deles.
        let base = if t.visiveis && !t.pequena {
            124.0
        } else {
            (self.altura * 0.05).max(16.0)
        };
        Border::new()
            .background(Color::argb(0x99, 0, 0, 0))
            .corner_radius(4.0)
            .padding(Thickness::xy(letra * 0.5, letra * 0.15))
            .margin(Thickness::new(24.0, 24.0, 24.0, base))
            .max_width(self.largura * 0.86)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Bottom)
            .is_hit_test_visible(false)
            .content(
                texto(&t.estado.texto, letra)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(TINTAS[usize::from(l.cor).min(3)])
                    .text_wrapping(TextWrapping::Wrap)
                    .text_alignment(TextAlignment::Center),
            )
    }

    /// Faixas de legenda e a aparência delas.
    fn menu_de_legendas(&self, t: &Tocador, e: &Enviar) -> View {
        let atual = self.dados.legenda.clone();
        let mut acoes = vec![Controle::Legenda(None)];
        let mut itens = vec![MenuItem::item(0usize, marcada("Desligada", t.estado.legenda.is_none()))];
        for l in &t.estado.legendas {
            itens.push(MenuItem::item(
                acoes.len(),
                marcada(&l.nome, t.estado.legenda == Some(l.id)),
            ));
            acoes.push(Controle::Legenda(Some(l.id)));
        }
        itens.push(MenuItem::separator("linha"));
        itens.push(MenuItem::item(acoes.len(), marcada("Abrir arquivo…", false)));
        acoes.push(Controle::AbrirLegenda);
        itens.extend(self.submenu_dos_addons(&mut acoes));
        if t.estado.legenda.is_some() {
            let s = format!("{:+.1} s", segundos(t.estado.atraso)).replace('.', ",");
            let nome = format!("Sincronia: {}", if t.estado.atraso == 0 { "normal" } else { &s });
            let mut sub = Vec::new();
            for (nome, n) in [
                ("Mostrar 0,5 s antes (G)", -MEIO_SEGUNDO),
                ("Mostrar 0,5 s depois (H)", MEIO_SEGUNDO),
                ("Voltar ao normal", 0),
            ] {
                sub.push(MenuItem::item(acoes.len(), nome));
                acoes.push(Controle::AtrasarLegenda(n));
            }
            itens.push(MenuItem::submenu("sincronia", marcada(&nome, false), sub));
        }
        itens.push(MenuItem::separator("linha2"));
        for (nome, opcoes, escolhida) in [("Tamanho", TAMANHOS, atual.tamanho), ("Cor", CORES, atual.cor)] {
            let mut sub = Vec::new();
            for (i, o) in (0u8..).zip(opcoes) {
                sub.push(MenuItem::item(acoes.len(), marcada(o, i == escolhida)));
                acoes.push(Controle::Aparencia(if nome == "Cor" {
                    Legenda {
                        cor: i,
                        ..atual.clone()
                    }
                } else {
                    Legenda {
                        tamanho: i,
                        ..atual.clone()
                    }
                }));
            }
            itens.push(MenuItem::submenu(nome, nome, sub));
        }
        botao_de_menu(glifo::LEGENDA, "Legendas", itens, e, acoes)
    }

    /// Espera ou erro, no centro do vídeo.
    fn meio(&self, t: &Tocador, e: &Enviar) -> Option<View> {
        if t.pergunta.is_some() {
            return Some(Self::pergunta_do_torrent(e));
        }
        let v: View = match t.estado.fase {
            Fase::Fim => self.cartao_do_proximo(t, e)?,
            Fase::Abrindo | Fase::Carregando => {
                let mut v = vec![keyed(
                    "anel",
                    ProgressRing::new()
                        .is_active(true)
                        .width(48.0)
                        .height(48.0)
                        .automation_name("Carregando"),
                )];
                if let Some(s) = nucleo::torrent::situacao() {
                    let s = texto(s, CORPO).foreground(BRANCO);
                    v.push(keyed("situacao", s.horizontal_alignment(HorizontalAlignment::Center)));
                }
                StackPanel::new().spacing(14.0).keyed_children(v).into()
            }
            Fase::Erro => StackPanel::new()
                .spacing(14.0)
                .max_width(460.0)
                .children((
                    texto("Não foi possível reproduzir", SUBTITULO)
                        .foreground(BRANCO)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    texto(&t.estado.erro, CORPO)
                        .foreground(BRANCO)
                        .text_wrapping(TextWrapping::Wrap)
                        .text_alignment(TextAlignment::Center),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .on_click(ao(e, Acao::Player(Controle::Repetir)))
                        .content("Tentar de novo"),
                ))
                .into(),
            _ => return None,
        };
        Some(
            Grid::new()
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .children((v,))
                .into(),
        )
    }

    fn volume(&self, t: &Tocador, e: &Enviar) -> StackPanel {
        let v = if t.mudo { 0.0 } else { f64::from(self.dados.volume) };
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(4.0)
            .children((
                botao_icone(
                    if v == 0.0 { glifo::MUDO } else { glifo::VOLUME },
                    if t.mudo { "Ligar o som" } else { "Sem som" },
                    ao(e, Acao::Player(Controle::Mudo)),
                ),
                Slider::new()
                    .width(110.0)
                    .maximum(100.0)
                    .value(v)
                    .vertical_alignment(VerticalAlignment::Center)
                    .automation_name("Volume")
                    .on_value_changed(e.callback(|v: f64| Message::Acao(Acao::Player(Controle::Volume(v))))),
            ))
    }

    fn controles(&self, t: &Tocador, e: &Enviar) -> Grid {
        let player = |c| ao(e, Acao::Player(c));
        let f = t.favorito();
        let favorito = self.dados.eh_favorito(f.grupo, &f.nome);
        let detalhe = match &t.item {
            Item::Canal(c) => self.programacao(&c.nome),
            Item::Titulo { capa, episodio, .. } => [
                episodio.map(|(t, n)| {
                    let d = self.detalhe.as_ref().filter(|d| d.capa.nome == capa.nome);
                    match d.and_then(|d| d.nome_do_episodio((t, n))) {
                        Some(nome) => format!("T{t}:E{n} · {nome}"),
                        None => format!("Temporada {t}, episódio {n}"),
                    }
                }),
                (!capa.ano.is_empty()).then(|| capa.ano.clone()),
                Some(t.versao(t.estado.fonte)).filter(|v| !v.is_empty() && v != "Assistir"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
            Item::Radio(_) => String::new(),
            Item::Arquivo { .. } => "Gravação".into(),
        };
        let mut nomes = vec![keyed(
            "nome",
            linha(&f.nome, SUBTITULO)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(BRANCO),
        )];
        for (chave, texto) in [("detalhe", detalhe), ("aviso", t.estado.aviso.clone())] {
            if !texto.is_empty() {
                nomes.push(keyed(
                    chave,
                    linha(texto, CORPO).foreground(Color::rgb(0xe0, 0xe0, 0xe0)),
                ));
            }
        }
        let mut sinais = vec![keyed(
            "sinal",
            texto(t.sinal(), CORPO).foreground(Color::rgb(0xe0, 0xe0, 0xe0)),
        )];
        if let Some(a) = t.atraso() {
            let quanto = format!("{} atrás do ao vivo", duracao(a as i64));
            sinais.insert(0, keyed("atraso", texto(quanto, CORPO).foreground(BRANCO)));
        } else if matches!(t.item, Item::Canal(_)) && t.estado.fase == Fase::Tocando && t.estado.duracao.is_none() {
            let aviso = StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((ponto(VIVO), texto("Ao vivo", CORPO).foreground(BRANCO)));
            sinais.insert(0, keyed("vivo", aviso));
        }
        if let Item::Canal(c) = &t.item
            && let Some((_, g)) = self.gravando(&c.nome)
        {
            let tempo = duracao(g.situacao().dura / SEGUNDO);
            sinais.insert(0, keyed("gravando", no_ar(format!("Gravando {tempo}"), CORPO, VIVO)));
        }
        let topo = Border::new()
            .background(VEU)
            .vertical_alignment(VerticalAlignment::Top)
            .padding(Thickness::xy(20.0, 12.0))
            .content(
                Grid::new()
                    .column_spacing(16.0)
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        StackPanel::new().spacing(2.0).keyed_children(nomes),
                        StackPanel::new()
                            .grid_column(1)
                            .orientation(Orientation::Horizontal)
                            .spacing(16.0)
                            .keyed_children(sinais),
                    )),
            );

        let pausado = t.estado.fase == Fase::Pausado;
        let tem_vizinho = self.vizinho(1).is_some() || self.vizinho(-1).is_some();
        let canal = matches!(t.item, Item::Canal(_));
        let (antes, depois) = if canal {
            ("Canal anterior", "Próximo canal")
        } else {
            ("Episódio anterior", "Próximo episódio")
        };
        let mut esquerda = vec![keyed(
            "pausar",
            Button::new()
                .style(ButtonStyle::Subtle)
                .width(44.0)
                .height(40.0)
                .padding(0.0)
                .element_ref(&t.foco)
                .automation_name(if pausado { "Reproduzir" } else { "Pausar" })
                .on_click(player(Controle::Pausar))
                .content(icone(if pausado { glifo::TOCAR } else { glifo::PAUSAR }, 20.0)),
        )];
        if t.estado.duracao.is_some() || t.janela().is_some() {
            esquerda.push(keyed(
                "voltar",
                botao_icone(glifo::VOLTAR, "Voltar 10 segundos", player(Controle::Avancar(-10))),
            ));
            esquerda.push(keyed(
                "avancar",
                botao_icone(glifo::AVANCAR, "Avançar 10 segundos", player(Controle::Avancar(10))),
            ));
        }
        if tem_vizinho {
            esquerda.push(keyed(
                "antes",
                botao_icone(glifo::ANTERIOR, antes, player(Controle::Vizinho(-1))),
            ));
            esquerda.push(keyed(
                "depois",
                botao_icone(glifo::PROXIMO, depois, player(Controle::Vizinho(1))),
            ));
        }
        if canal && self.dados.canal_anterior.is_some() {
            esquerda.push(keyed(
                "ultimo",
                botao_icone(glifo::ULTIMO, "Voltar ao último canal", player(Controle::Ultimo)),
            ));
        }
        esquerda.push(keyed("volume", self.volume(t, e)));

        let mut direita = Vec::new();
        if t.estado.duracao.is_some() {
            let nomes = VELOCIDADES.iter().map(|v| {
                let nome = if *v == 1.0 {
                    "Normal".to_string()
                } else {
                    format!("{v}x").replace('.', ",")
                };
                (nome, (*v - t.estado.velocidade).abs() < 0.01)
            });
            direita.push(keyed(
                "velocidade",
                menu(glifo::VELOCIDADE, "Velocidade", nomes, e, |i| {
                    Controle::Velocidade(VELOCIDADES[i])
                }),
            ));
        }
        if t.estado.duracao.is_some() || !t.estado.legendas.is_empty() {
            direita.push(keyed("legendas", self.menu_de_legendas(t, e)));
        }
        if t.estado.audios.len() > 1 {
            let audios: Vec<u32> = t.estado.audios.iter().map(|a| a.id).collect();
            let nomes = t
                .estado
                .audios
                .iter()
                .map(|a| (a.nome.clone(), Some(a.id) == t.estado.audio));
            direita.push(keyed(
                "audio",
                menu(glifo::AUDIO, "Áudio", nomes, e, move |i| Controle::Audio(audios[i])),
            ));
        }
        if t.fontes.len() > 1 {
            let nomes = t.fontes.iter().enumerate().map(|(i, f)| {
                let nome = f.nome.clone().or_else(|| f.qualidade.clone()).filter(|n| !n.is_empty());
                (
                    nome.map_or(format!("Fonte {}", i + 1), |n| format!("{}. {n}", i + 1)),
                    i == t.estado.fonte,
                )
            });
            direita.push(keyed(
                "fontes",
                menu(glifo::FONTES, "Trocar de fonte", nomes, e, Controle::Fonte),
            ));
        }
        if let Some(b) = self.botao_de_gravar(t, e) {
            direita.push(keyed("gravar", b));
        }
        if let Some(m) = self.menu_da_abertura(t, e) {
            direita.push(keyed("abertura", m));
        }
        direita.push(keyed("timer", self.menu_do_timer(t.episodio().is_some(), e)));
        if !matches!(t.item, Item::Arquivo { .. }) {
            direita.push(keyed(
                "favorito",
                botao_icone(
                    if favorito { glifo::CORACAO_CHEIO } else { glifo::CORACAO },
                    if favorito {
                        "Remover dos favoritos"
                    } else {
                        "Adicionar aos favoritos"
                    },
                    ao(e, Acao::Favoritar(f)),
                ),
            ));
        }
        if canal {
            direita.push(keyed(
                "lista",
                botao_icone(glifo::LISTA, "Lista de canais", player(Controle::Lista)),
            ));
        }
        direita.push(keyed(
            "preencher",
            botao_icone(
                glifo::PREENCHER,
                if t.preenche {
                    "Mostrar a imagem inteira"
                } else {
                    "Preencher a tela"
                },
                player(Controle::Preencher),
            ),
        ));
        direita.push(keyed(
            "janelinha",
            botao_icone(
                glifo::JANELINHA,
                "Janelinha por cima das outras",
                player(Controle::Janelinha),
            ),
        ));
        direita.push(keyed(
            "cheia",
            botao_icone(
                if t.cheia { glifo::JANELA } else { glifo::CHEIA },
                if t.cheia { "Sair da tela cheia" } else { "Tela cheia" },
                player(Controle::Cheia),
            ),
        ));
        direita.push(keyed(
            "fechar",
            botao_icone(glifo::FECHAR, "Fechar o vídeo", player(Controle::Fechar)),
        ));

        let fila = || StackPanel::new().orientation(Orientation::Horizontal).spacing(4.0);
        let mut base = Vec::new();
        if let Some(d) = t.estado.duracao {
            let p = t.posicao();
            base.push(keyed(
                format!("tempo{}", t.vez),
                Grid::new()
                    .column_spacing(12.0)
                    .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .children((
                        texto(duracao(p as i64), LEGENDA).foreground(BRANCO),
                        Slider::new()
                            .grid_column(1)
                            .maximum(segundos(d).max(1.0))
                            .value(p)
                            .automation_name("Posição")
                            .on_value_changed(e.callback(|v: f64| Message::Acao(Acao::Player(Controle::Posicao(v))))),
                        texto(duracao(segundos(d) as i64), LEGENDA)
                            .foreground(BRANCO)
                            .grid_column(2),
                    )),
            ));
        }
        if t.estado.duracao.is_none()
            && let Some(b) = self.barra_ao_vivo(t, e)
        {
            base.push(keyed(format!("rever{}", t.vez), b));
        }
        base.push(keyed(
            "botoes",
            Grid::new().children((
                fila()
                    .keyed_children(esquerda)
                    .horizontal_alignment(HorizontalAlignment::Left),
                fila()
                    .keyed_children(direita)
                    .horizontal_alignment(HorizontalAlignment::Right),
            )),
        ));
        let rodape = Border::new()
            .background(VEU)
            .vertical_alignment(VerticalAlignment::Bottom)
            .padding(Thickness::new(16.0, 8.0, 16.0, 10.0))
            .content(StackPanel::new().spacing(2.0).keyed_children(base));
        Grid::new()
            .opacity(if t.visiveis { 1.0 } else { 0.0 })
            .is_hit_test_visible(t.visiveis)
            .children((topo, rodape))
    }

    fn lista_de_canais(&self, t: &Tocador, e: &Enviar) -> Border {
        let (canais, vistos, guia, e) = (
            Rc::clone(&self.canais),
            Rc::clone(&self.canais_vistos),
            Rc::clone(&self.guia),
            e.clone(),
        );
        let atual = match &t.item {
            Item::Canal(c) => c.nome.clone(),
            _ => String::new(),
        };
        let agora = sistema::agora();
        let lista = ItemsRepeater::new().virtual_source(VirtualSource::new(
            self.versao,
            vistos.len(),
            |i| i,
            move |i| {
                let c = &canais[vistos[i] as usize];
                let programa = guia
                    .agora(&c.nome, agora)
                    .0
                    .map_or(c.categoria.clone(), |p| p.2.clone());
                Button::new()
                    .style(if c.nome == atual {
                        ButtonStyle::Default
                    } else {
                        ButtonStyle::Subtle
                    })
                    .height(LINHA_CANAL - 4.0)
                    .margin(Thickness::new(8.0, 2.0, 12.0, 2.0))
                    .padding(Thickness::xy(8.0, 0.0))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .automation_name(&c.nome)
                    .on_click(ao(&e, Acao::Assistir(c.nome.clone())))
                    .content(
                        Grid::new()
                            .column_spacing(12.0)
                            .columns([GridLength::Auto, GridLength::STAR])
                            .children((
                                logo(&c.logo, &c.nome, 32.0),
                                StackPanel::new()
                                    .grid_column(1)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .children((
                                        linha(&c.nome, CORPO).foreground(BRANCO),
                                        linha(programa, LEGENDA).foreground(Color::rgb(0xc8, 0xc8, 0xc8)),
                                    )),
                            )),
                    )
            },
        ));
        Border::new()
            .background(Color::argb(0xe6, 0x1c, 0x1c, 0x1c))
            .corner_radius(CANTO)
            .width(320.0)
            .margin(Thickness::new(0.0, 84.0, 16.0, 84.0))
            .padding(Thickness::xy(0.0, 8.0))
            .horizontal_alignment(HorizontalAlignment::Right)
            .content(
                ScrollView::new()
                    .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                    .content(lista),
            )
    }

    /// As rádios tocam enquanto se navega.
    pub(super) fn barra_da_radio(&self, t: &Tocador, e: &Enviar) -> Border {
        let c = cores(self.esquema);
        let f = t.favorito();
        let favorito = self.dados.eh_favorito(f.grupo, &f.nome);
        let pausado = t.estado.fase == Fase::Pausado;
        let situacao = match t.estado.fase {
            Fase::Abrindo | Fase::Carregando => "Conectando…",
            Fase::Tocando => "Ao vivo",
            Fase::Pausado => "Pausada",
            Fase::Erro => &t.estado.erro,
            _ => "",
        };
        let player = |c| ao(e, Acao::Player(c));
        let botao = if t.estado.fase == Fase::Erro {
            botao_icone(glifo::ATUALIZAR, "Tentar de novo", player(Controle::Repetir))
        } else {
            botao_icone(
                if pausado { glifo::TOCAR } else { glifo::PAUSAR },
                if pausado { "Reproduzir" } else { "Pausar" },
                player(Controle::Pausar),
            )
        };
        Border::new()
            .height(68.0)
            .padding(Thickness::xy(16.0, 0.0))
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .content(
                Grid::new()
                    .column_spacing(12.0)
                    .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .children((
                        logo(&f.capa, &f.nome, 40.0),
                        StackPanel::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((
                                linha(&f.nome, CORPO).font_weight(FontWeight::SEMI_BOLD),
                                if t.estado.fase == Fase::Tocando {
                                    View::from(no_ar(situacao, LEGENDA, c.vivo))
                                } else {
                                    linha(situacao, LEGENDA).foreground(c.fraco).into()
                                },
                            )),
                        StackPanel::new()
                            .grid_column(2)
                            .orientation(Orientation::Horizontal)
                            .spacing(4.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((
                                botao,
                                self.volume(t, e),
                                self.menu_do_timer(false, e),
                                botao_icone(
                                    if favorito { glifo::CORACAO_CHEIO } else { glifo::CORACAO },
                                    if favorito {
                                        "Remover dos favoritos"
                                    } else {
                                        "Adicionar aos favoritos"
                                    },
                                    ao(e, Acao::Favoritar(f.clone())),
                                ),
                                botao_icone(glifo::FECHAR, "Desligar a rádio", player(Controle::Fechar)),
                            )),
                    )),
            )
    }
}

/// Botão que abre as opções; a atual leva uma marca.
fn menu(
    g: &str,
    nome: &str,
    opcoes: impl Iterator<Item = (String, bool)>,
    e: &Enviar,
    acao: impl Fn(usize) -> Controle,
) -> View {
    let itens: Vec<MenuItem> = opcoes
        .enumerate()
        .map(|(i, (n, atual))| MenuItem::item(i, marcada(&n, atual)))
        .collect();
    let acoes = (0..itens.len()).map(acao).collect();
    botao_de_menu(g, nome, itens, e, acoes)
}

/// Cada item do menu tem por chave a posição da sua ação.
pub fn botao_de_menu(g: &str, nome: &str, itens: Vec<MenuItem>, e: &Enviar, acoes: Vec<Controle>) -> View {
    Button::new()
        .style(ButtonStyle::Subtle)
        .width(40.0)
        .height(36.0)
        .padding(0.0)
        .automation_name(nome)
        .content(icone(g, 16.0))
        .menu(Menu::new(
            itens,
            e.callback(move |k: Key| {
                let i = (0..acoes.len()).find(|&i| Key::from(i) == k).unwrap_or(0);
                Message::Acao(Acao::Player(acoes[i].clone()))
            }),
        ))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nome_da_resolucao() {
        let r = |l, a| resolucao((l, a)).unwrap_or_default();
        assert_eq!(r(1920, 1080), "1080p");
        assert_eq!(r(1920, 800), "1080p");
        assert_eq!(r(1280, 534), "720p");
        assert_eq!(r(720, 480), "480p");
        assert_eq!(r(1080, 1920), "1080p");
        assert_eq!(r(3840, 2160), "2160p");
        assert_eq!(r(1920, 1088), "1080p");
        assert_eq!(r(2560, 1080), "1440p");
        assert_eq!(r(3440, 1440), "1440p");
        assert_eq!(r(3840, 1600), "2160p");
        assert_eq!(r(7680, 4320), "4320p");
        assert_eq!(resolucao((0, 0)), None);
    }
}
