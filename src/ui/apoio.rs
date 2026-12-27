//! O que acompanha o vídeo: pular abertura, próximo episódio, timer para dormir, janelinha,
//! escolha da fonte, canal ao vivo com volta e legendas de fora.

use super::tema::*;
use super::tocador::{Controle, Item, Tocador, segundos};
use super::{Acao, Enviar, Janela, Message, ao, duracao};
use crate::sistema::{self, Arquivo};
use nucleo::dados::{resumo, tocaveis};
use nucleo::formato::Fonte;
use nucleo::legendas::{self, Achada};
use nucleo::player::{Fala, Fase, SEGUNDO, Tempo};
use nucleo::trechos::{self, Parte, Trecho};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_reactor::*;

const CONTAGEM: u8 = 10;
/// Tocando bem por este tempo, a fonte é lembrada para a próxima vez.
const PROVADA: Duration = Duration::from_secs(20);
/// Uma fonte que falhou fica por último durante este tempo.
const CASTIGO: Duration = Duration::from_secs(600);
/// O botão de pular some sozinho; volta quando os controles aparecem.
const A_VISTA: Duration = Duration::from_secs(12);
/// Atraso, em segundos, a partir do qual o canal deixa de ser "ao vivo".
const ATRASADO: f64 = 15.0;
pub const MEIO_SEGUNDO: Tempo = SEGUNDO / 2;
pub const TIMERS: [u64; 3] = [30, 60, 90];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dormir {
    Em(Instant),
    FimDoEpisodio,
}

/// O que gravar do canal aberto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quanto {
    AteParar,
    /// Até o fim do programa.
    Programa,
    /// Também a parte já guardada para rever.
    DesdeOComeco,
}

pub enum Procura {
    Buscando,
    Achadas(Vec<Achada>),
    Falhou(String),
}

/// Por que nome a fonte que funcionou é lembrada.
fn quem(item: &Item, fontes: &[Fonte]) -> Option<String> {
    match item {
        Item::Canal(c) => Some(format!("c|{}", c.nome)),
        Item::Titulo { capa, episodio, .. } => {
            let versao = fontes.first().and_then(|f| f.nome.as_deref()).unwrap_or_default();
            let serie = capa.tipo.eh_serie();
            Some(format!("t|{serie}|{}|{episodio:?}|{versao}", capa.nome))
        }
        Item::Radio(_) | Item::Arquivo { .. } => None,
    }
}

/// Canais falham um a um; em filmes e séries, quem falha é o servidor inteiro.
fn falha(item: &Item, url: &str) -> u64 {
    match item {
        Item::Titulo { .. } => {
            let depois = url.split("://").nth(1).unwrap_or(url);
            resumo(depois.split('/').next().unwrap_or(depois))
        }
        _ => resumo(url),
    }
}

/// Onde o vídeo está nos trechos, e em quantos segundos isso muda.
fn onde(v: &[Trecho], t: f64) -> (Option<usize>, Option<f64>) {
    let falta = v
        .iter()
        .flat_map(|x| [Some(x.inicio), x.fim])
        .flatten()
        .map(|b| b - t)
        .filter(|d| *d > 0.0)
        .min_by(f64::total_cmp);
    (v.iter().position(|x| x.contem(t)), falta)
}

impl Tocador {
    /// O começo e o ponto ao vivo do que dá para rever, em segundos, se já vale mostrar.
    pub fn janela(&self) -> Option<(f64, f64)> {
        let (a, b) = self.estado.janela?;
        (b - a > (ATRASADO * SEGUNDO as f64) as Tempo).then(|| (segundos(a), segundos(b)))
    }

    /// Segundos atrás do que está no ar.
    pub fn atraso(&self) -> Option<f64> {
        let atras = self.janela()?.1 - self.posicao();
        (atras > ATRASADO).then_some(atras)
    }

    fn trecho_a_vista(&self) -> Option<Parte> {
        let mostra = self.visiveis || self.desde_trecho.is_some_and(|d| d.elapsed() < A_VISTA);
        self.trechos.get(self.trecho?).map(|t| t.parte).filter(|_| mostra)
    }
}

impl Janela {
    /// A fonte por onde começar: a que funcionou da última vez ou a primeira que não falhou há pouco.
    pub(super) fn fonte_inicial(&self, item: &Item, fontes: &[Fonte]) -> usize {
        let Some(quem) = quem(item, fontes) else { return 0 };
        // A versão escolhida, dublada ou legendada, vale mais que a fonte.
        let n = match item {
            Item::Titulo { .. } => fontes.iter().take_while(|f| f.nome == fontes[0].nome).count(),
            _ => fontes.len(),
        };
        let v = &fontes[..n];
        let serve = |i: &usize| {
            let quando = self.falhas.get(&falha(item, &v[*i].url));
            quando.is_none_or(|q| q.elapsed() > CASTIGO)
        };
        let boa = self.dados.fonte_boa(&quem, v).filter(serve);
        boa.or_else(|| (0..n).find(serve)).unwrap_or(0)
    }

    /// Anota as fontes que falharam e, quando uma toca, espera para ver se ela serve.
    pub(super) fn notar_fonte(&mut self, context: &ComponentContext<Self>) {
        let Some(t) = &mut self.player else { return };
        let (n, agora) = (t.fontes.len().max(1), t.estado.fonte);
        let falhou = t.estado.fase == Fase::Erro;
        if falhou || agora != t.em_uso {
            t.provada = None;
            // O player passa por elas em ordem; com erro, todas foram tentadas.
            let quantas = if falhou { n } else { (agora + n - t.em_uso) % n };
            for f in (0..quantas).filter_map(|i| t.fontes.get((t.em_uso + i) % n)) {
                self.falhas.insert(falha(&t.item, &f.url), Instant::now());
            }
            t.em_uso = agora;
        }
        if t.estado.fase == Fase::Tocando && t.provada.is_none() {
            t.provada = Some(context.set_timeout(PROVADA, Message::Provada(t.vez)));
        }
    }

    pub(super) fn fonte_provada(&mut self, vez: u32) {
        let Some(t) = self.player.as_ref().filter(|t| t.vez == vez) else {
            return;
        };
        let e = t.player.estado();
        let (Some(quem), Some(f)) = (quem(&t.item, &t.fontes), t.fontes.get(e.fonte)) else {
            return;
        };
        if e.fase != Fase::Tocando {
            return;
        }
        let (url, castigo) = (f.url.clone(), falha(&t.item, &f.url));
        self.falhas.remove(&castigo);
        let mut novos = (*self.dados).clone();
        if novos.guardar_fonte(&quem, &url) {
            self.mudar_dados(|d| *d = novos);
        }
    }

    /// Busca onde ficam a abertura e os créditos do episódio que está tocando.
    pub(super) fn buscar_trechos(&mut self, context: &ComponentContext<Self>) {
        let (Some(t), Some(d)) = (&mut self.player, &self.detalhe) else {
            return;
        };
        let Item::Titulo { capa, episodio, .. } = &t.item else {
            return;
        };
        let Some(episodio) = episodio.filter(|_| capa.nome == d.capa.nome) else {
            return;
        };
        let codigo = self.fichas.codigo(capa.tipo, &capa.nome).or(d.info.codigo);
        let codigos = (codigo, d.info.imdb.clone());
        if codigos == (None, None) || !t.trechos.is_empty() || t.codigos.as_ref() == Some(&codigos) {
            return;
        }
        t.codigos = Some(codigos.clone());
        let vez = t.vez;
        context.spawn_background(move |_| {
            Message::Trechos(vez, trechos::buscar(codigos.0, codigos.1.as_deref(), episodio))
        });
    }

    pub(super) fn trechos_chegaram(&mut self, vez: u32, v: Vec<Trecho>, context: &ComponentContext<Self>) {
        if let Some(t) = self.player.as_mut().filter(|t| t.vez == vez)
            && !v.is_empty()
        {
            t.trechos = v;
            self.acertar_trecho(context);
        }
    }

    /// Mostra ou esconde o botão de pular e marca a hora da próxima conferência.
    pub(super) fn acertar_trecho(&mut self, context: &ComponentContext<Self>) {
        let sozinho = self.dados.pular_aberturas;
        let Some(t) = &mut self.player else { return };
        t.fronteira = None;
        if t.trechos.is_empty() {
            return;
        }
        let e = t.player.estado();
        if e.fase != Fase::Tocando {
            return;
        }
        let (mut trecho, mut falta) = onde(&t.trechos, segundos(e.posicao));
        if let Some(i) = trecho
            && sozinho
            && t.trechos[i].parte != Parte::Creditos
            && !t.pulados.contains(&i)
            && let Some(fim) = t.trechos[i].fim
        {
            // Quem voltou de propósito para ver a abertura não é mandado para a frente de novo.
            t.pulados.push(i);
            t.player.buscar((fim * SEGUNDO as f64) as Tempo);
            (trecho, falta) = onde(&t.trechos, fim);
        }
        if trecho != t.trecho {
            t.trecho = trecho;
            t.desde_trecho = trecho.map(|_| Instant::now());
        }
        let mut espera = falta.map(|f| f / e.velocidade.max(0.25) + 0.1);
        if let Some(d) = t.desde_trecho {
            let some = A_VISTA.saturating_sub(d.elapsed()).as_secs_f64();
            if some > 0.0 {
                espera = Some(espera.map_or(some, |e| e.min(some)) + 0.05);
            }
        }
        t.fronteira = espera.map(|s| {
            let s = Duration::from_secs_f64(s.clamp(0.2, 60.0));
            context.set_timeout(s, Message::Fronteira)
        });
    }

    pub(super) fn pular_trecho(&mut self, context: &ComponentContext<Self>) {
        let Some(t) = &mut self.player else { return };
        let Some(x) = t.trecho.map(|i| t.trechos[i]) else {
            return;
        };
        match (x.parte, x.fim) {
            (Parte::Creditos, _) => self.controlar(Controle::Vizinho(1), context),
            (_, Some(fim)) => {
                t.alvo = None;
                t.trecho = None;
                t.desde_trecho = None;
                t.player.buscar((fim * SEGUNDO as f64) as Tempo);
                t.fronteira = Some(context.set_timeout(Duration::from_secs(1), Message::Fronteira));
            }
            _ => {}
        }
    }

    /// O episódio acabou: conta alguns segundos antes do próximo.
    pub(super) fn episodio_acabou(&mut self, context: &ComponentContext<Self>) {
        let titulo = |t: &Tocador| matches!(t.item, Item::Titulo { .. });
        let segue = self.player.as_ref().is_some_and(titulo) && self.vizinho(1).is_some();
        if self.dormir == Some(Dormir::FimDoEpisodio) || !segue {
            return self.fechar_player();
        }
        self.salvar_ponto();
        if let Some(t) = &mut self.player {
            t.contagem = Some(CONTAGEM);
            t.lista = false;
            t.passo = Some(context.set_timeout(Duration::from_secs(1), Message::Contagem));
        }
    }

    pub(super) fn contar(&mut self, context: &ComponentContext<Self>) {
        let Some(t) = &mut self.player else { return };
        match t.contagem {
            Some(n) if n > 1 => {
                t.contagem = Some(n - 1);
                t.passo = Some(context.set_timeout(Duration::from_secs(1), Message::Contagem));
            }
            Some(_) => self.controlar(Controle::Vizinho(1), context),
            None => {}
        }
    }

    pub(super) fn programar_sono(&mut self, d: Option<Dormir>, context: &ComponentContext<Self>) {
        self.dormir = d;
        self._dormir = match d {
            Some(Dormir::Em(q)) => {
                Some(context.set_timeout(q.saturating_duration_since(Instant::now()), Message::Dormir))
            }
            _ => None,
        };
        // A barra da rádio fica fora da página, mas o recado, não.
        self.versao += 1;
    }

    pub(super) fn hora_de_dormir(&mut self) {
        if matches!(self.dormir, Some(Dormir::Em(q)) if q <= Instant::now()) {
            self.fechar_player();
            self.recado("O timer desligou o que estava tocando.".into());
        }
    }

    /// Opções do timer, com o que falta na escolhida.
    pub(super) fn menu_do_timer(&self, episodio: bool, e: &Enviar) -> View {
        let mut nomes = vec![("Desligado".to_string(), self.dormir.is_none())];
        let mut acoes = vec![Controle::Dormir(None)];
        for m in TIMERS {
            nomes.push((format!("{m} minutos"), false));
            acoes.push(Controle::Dormir(Some(m)));
        }
        if episodio {
            nomes.push(("No fim do episódio".into(), self.dormir == Some(Dormir::FimDoEpisodio)));
            acoes.push(Controle::DormirNoFim);
        }
        let falta = match self.dormir {
            Some(Dormir::Em(q)) => {
                let m = q.saturating_duration_since(Instant::now()).as_secs().div_ceil(60);
                format!("Timer para dormir: faltam {m} min")
            }
            Some(Dormir::FimDoEpisodio) => "Timer para dormir: no fim do episódio".into(),
            None => "Timer para dormir".into(),
        };
        let itens = nomes
            .iter()
            .enumerate()
            .map(|(i, (n, sim))| MenuItem::item(i, marcada(n, *sim)))
            .collect();
        let g = if self.dormir.is_some() {
            glifo::LUA_CHEIA
        } else {
            glifo::LUA
        };
        super::tocador::botao_de_menu(g, &falta, itens, e, acoes)
    }

    pub(super) fn trocar_janelinha(&mut self) {
        let Some(t) = self.player.as_mut().filter(|t| t.tela.is_some()) else {
            return;
        };
        if t.cheia {
            t.cheia = false;
            sistema::tela_cheia(self.janela, false);
        }
        t.pequena = !t.pequena;
        t.lista = false;
        t.procura = None;
        sistema::janelinha(self.janela, t.pequena);
    }

    /// Grava o canal aberto, pela mesma conexão.
    pub(super) fn gravar_aberto(&mut self, q: Quanto, context: &ComponentContext<Self>) {
        let Some(t) = &self.player else { return };
        let Item::Canal(c) = &t.item else { return };
        let (c, agora) = (c.clone(), sistema::agora());
        let programa = self.guia.agora(&c.nome, agora).0.cloned();
        let e = t.player.estado();
        let desde = match (q, &programa, e.janela) {
            (Quanto::DesdeOComeco, Some(p), Some((a, b))) => Some((b - (agora - p.0) * SEGUNDO).max(a)),
            _ => None,
        };
        let ate = programa.as_ref().filter(|_| q != Quanto::AteParar).map(|p| p.1);
        let nome = programa.map(|p| p.2).unwrap_or_default();
        self.gravar(&c, nome, ate, desde, e.fonte, context);
    }

    /// Botão de gravar: abre as opções ou para a gravação deste canal.
    pub(super) fn botao_de_gravar(&self, t: &Tocador, e: &Enviar) -> Option<View> {
        let Item::Canal(c) = &t.item else { return None };
        if let Some((id, _)) = self.gravando(&c.nome) {
            let b = Button::new()
                .style(ButtonStyle::Subtle)
                .width(40.0)
                .height(36.0)
                .padding(0.0)
                .automation_name("Parar a gravação")
                .on_click(ao(e, Acao::PararGravacao(*id)))
                .content(icone(glifo::PARAR, 16.0).foreground(VIVO))
                .tooltip("Parar a gravação");
            return Some(b);
        }
        let agora = sistema::agora();
        let mut nomes = vec!["Gravar até eu parar".to_string()];
        let mut acoes = vec![Controle::Gravar(Quanto::AteParar)];
        if let Some(p) = self.guia.agora(&c.nome, agora).0 {
            let fim = sistema::hora(p.1);
            nomes.push(format!("Gravar até o fim do programa, às {fim}"));
            acoes.push(Controle::Gravar(Quanto::Programa));
            if let Some((a, b)) = t.janela() {
                let guardado = (b - a).min((agora - p.0) as f64);
                if guardado > 60.0 {
                    let min = (guardado / 60.0) as i64;
                    nomes.push(format!("Gravar o programa com os últimos {min} min"));
                    acoes.push(Controle::Gravar(Quanto::DesdeOComeco));
                }
            }
        }
        let itens = nomes
            .iter()
            .enumerate()
            .map(|(i, n)| MenuItem::item(i, n.as_str()))
            .collect();
        Some(super::tocador::botao_de_menu(glifo::GRAVAR, "Gravar", itens, e, acoes))
    }

    pub(super) fn procurar_legenda(&mut self, context: &ComponentContext<Self>) {
        let Some(t) = &mut self.player else { return };
        let Item::Titulo { capa, episodio, .. } = &t.item else {
            return;
        };
        t.lista = false;
        let chave = self.dados.chave_subdl.clone();
        if chave.is_empty() {
            t.procura = Some(Procura::Falhou(
                "Para buscar legendas, guarde a sua chave gratuita do SubDL em Ajustes. Um arquivo .srt do computador abre sem chave.".into(),
            ));
            return;
        }
        let pedido = legendas::Pedido {
            tmdb: self
                .fichas
                .codigo(capa.tipo, &capa.nome)
                .or_else(|| self.detalhe.as_ref().filter(|d| d.capa.nome == capa.nome)?.info.codigo),
            nome: capa.nome.clone(),
            episodio: *episodio,
        };
        t.procura = Some(Procura::Buscando);
        let vez = t.vez;
        context.spawn_background(move |_| {
            Message::Achadas(vez, legendas::buscar(&pedido, &chave).map_err(|e| e.to_string()))
        });
    }

    pub(super) fn legendas_chegaram(&mut self, vez: u32, r: Result<Vec<Achada>, String>) {
        if let Some(t) = self.player.as_mut().filter(|t| t.vez == vez && t.procura.is_some()) {
            t.procura = Some(match r {
                Ok(v) if v.is_empty() => Procura::Falhou("Nenhuma legenda em português ou inglês.".into()),
                Ok(v) => Procura::Achadas(v),
                Err(e) => Procura::Falhou(format!("Não deu certo: {e}.")),
            });
        }
    }

    pub(super) fn baixar_legenda(&mut self, i: usize, context: &ComponentContext<Self>) {
        let chave = self.dados.chave_subdl.clone();
        let Some(t) = &mut self.player else { return };
        let episodio = t.episodio();
        let Some(Procura::Achadas(v)) = &t.procura else { return };
        let Some(a) = v.get(i).cloned() else { return };
        t.procura = Some(Procura::Buscando);
        let vez = t.vez;
        context.spawn_background(move |_| {
            let r = legendas::baixar(&a, episodio, &chave).map_err(|e| e.to_string());
            Message::Falas(vez, format!("{}, da internet", a.lingua), r)
        });
    }

    pub(super) fn abrir_legenda(&mut self, context: &ComponentContext<Self>) {
        let Some(t) = &self.player else { return };
        let (h, vez, episodio) = (self.janela, t.vez, t.episodio());
        context.spawn_background(move |_| {
            let Some(c) = sistema::escolher_arquivo(h, Arquivo::Legenda) else {
                return Message::Nada;
            };
            let nome = c.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let r = legendas::do_arquivo(&c, episodio).map_err(|e| e.to_string());
            Message::Falas(vez, nome, r)
        });
    }

    pub(super) fn falas_chegaram(&mut self, vez: u32, nome: String, r: Result<Vec<Fala>, String>) {
        if let Some(t) = self.player.as_mut().filter(|t| t.vez == vez) {
            t.procura = match r {
                Ok(v) => {
                    t.player.legenda_externa(nome, v);
                    t.estado = t.player.estado();
                    None
                }
                Err(e) => Some(Procura::Falhou(format!("Não foi possível abrir a legenda: {e}."))),
            };
        }
    }

    /// Botão que aparece durante a abertura, o resumo e os créditos.
    pub(super) fn botao_de_pular(&self, t: &Tocador, e: &Enviar) -> Option<Button> {
        if t.contagem.is_some() {
            return None;
        }
        let nome = match t.trecho_a_vista()? {
            Parte::Resumo => "Pular resumo",
            Parte::Abertura => "Pular abertura",
            Parte::Creditos => {
                self.vizinho(1)?;
                "Próximo episódio"
            }
        };
        let base = match (t.pequena, t.visiveis) {
            (true, _) => 56.0,
            (_, true) => 124.0,
            _ => 48.0,
        };
        Some(
            Button::new()
                .height(40.0)
                .padding(Thickness::xy(20.0, 0.0))
                .margin(Thickness::new(0.0, 0.0, if t.pequena { 12.0 } else { 36.0 }, base))
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Bottom)
                .background(Color::argb(0xe6, 0x2b, 0x2b, 0x2b))
                .automation_name(nome)
                .on_click(ao(e, Acao::Player(Controle::PularTrecho)))
                .content(rotulado(glifo::PULAR, nome)),
        )
    }

    /// Cartão com os segundos que faltam para o próximo episódio.
    pub(super) fn cartao_do_proximo(&self, t: &Tocador, e: &Enviar) -> Option<View> {
        let n = t.contagem?;
        let Some(Acao::TocarTitulo(Some((temporada, episodio)), _)) = self.vizinho(1) else {
            return None;
        };
        let nome = self
            .detalhe
            .as_ref()
            .and_then(|d| d.nome_do_episodio((temporada, episodio)));
        let mut v = vec![
            keyed(
                "conta",
                texto(
                    format!("Próximo episódio em {n} s"),
                    if t.pequena { CORPO } else { SUBTITULO },
                )
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(BRANCO),
            ),
            keyed(
                "qual",
                linha(
                    match nome {
                        Some(x) => format!("T{temporada}:E{episodio} · {x}"),
                        None => format!("Temporada {temporada}, episódio {episodio}"),
                    },
                    CORPO,
                )
                .foreground(Color::rgb(0xe0, 0xe0, 0xe0)),
            ),
        ];
        v.push(keyed(
            "botoes",
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ao(e, Acao::Player(Controle::Vizinho(1))))
                        .content("Assistir agora"),
                    Button::new()
                        .on_click(ao(e, Acao::Player(Controle::Fechar)))
                        .content("Cancelar"),
                )),
        ));
        Some(
            Border::new()
                .background(Color::argb(0xe6, 0x1c, 0x1c, 0x1c))
                .corner_radius(CANTO)
                .padding(if t.pequena { 16.0 } else { 24.0 })
                .max_width(460.0)
                .content(StackPanel::new().spacing(4.0).keyed_children(v))
                .into(),
        )
    }

    /// Barra do canal ao vivo: até onde dá para voltar e quanto falta para o que está no ar.
    pub(super) fn barra_ao_vivo(&self, t: &Tocador, e: &Enviar) -> Option<Grid> {
        let (a, b) = t.janela()?;
        let atraso = t.atraso();
        let fracao = ((t.posicao() - a) / (b - a)).clamp(0.0, 1.0);
        let fracao = if atraso.is_none() { 1.0 } else { fracao };
        let ponta: View = match atraso {
            Some(_) => Button::new()
                .style(ButtonStyle::Subtle)
                .height(28.0)
                .padding(Thickness::xy(8.0, 0.0))
                .on_click(ao(e, Acao::Player(Controle::AoVivo)))
                .content(texto("Voltar ao vivo", LEGENDA))
                .into(),
            None => no_ar("Ao vivo", LEGENDA, VIVO).into(),
        };
        Some(
            Grid::new()
                .column_spacing(12.0)
                .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                .children((
                    texto(format!("−{}", duracao(atraso.unwrap_or(b - a) as i64)), LEGENDA).foreground(BRANCO),
                    // O máximo não muda, para o controle não ajustar o valor sozinho.
                    Slider::new()
                        .grid_column(1)
                        .maximum(ESCALA)
                        .value(fracao * ESCALA)
                        .automation_name("Posição no canal")
                        .on_value_changed(
                            e.callback(|v: f64| Message::Acao(Acao::Player(Controle::Rever(v / ESCALA)))),
                        ),
                    Grid::new()
                        .grid_column(2)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children((ponta,)),
                )),
        )
    }

    /// Resultado da busca de legendas, ao lado do vídeo.
    pub(super) fn painel_de_legendas(&self, t: &Tocador, e: &Enviar) -> Option<Border> {
        let p = t.procura.as_ref()?;
        let corpo: View = match p {
            Procura::Buscando => ProgressRing::new()
                .is_active(true)
                .width(32.0)
                .height(32.0)
                .margin(24.0)
                .automation_name("Buscando legendas")
                .into(),
            Procura::Falhou(m) => StackPanel::new()
                .spacing(16.0)
                .margin(Thickness::xy(16.0, 8.0))
                .children((
                    texto(m, CORPO).foreground(BRANCO).text_wrapping(TextWrapping::Wrap),
                    Button::new()
                        .on_click(ao(e, Acao::Player(Controle::AbrirLegenda)))
                        .content("Abrir arquivo de legenda…"),
                ))
                .into(),
            Procura::Achadas(v) => {
                let (v, e): (Rc<Vec<Achada>>, Enviar) = (Rc::new(v.clone()), e.clone());
                let linhas = v.iter().enumerate().map(|(i, a)| {
                    keyed(
                        i.to_string(),
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .padding(Thickness::xy(12.0, 8.0))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .horizontal_content_alignment(HorizontalAlignment::Left)
                            .automation_name(format!("{}, {}", a.lingua, a.nome))
                            .on_click(ao(&e, Acao::Player(Controle::BaixarLegenda(i))))
                            .content(
                                StackPanel::new().spacing(2.0).children((
                                    linha(a.lingua, CORPO).foreground(BRANCO),
                                    texto(&a.nome, LEGENDA)
                                        .foreground(Color::rgb(0xc8, 0xc8, 0xc8))
                                        .text_wrapping(TextWrapping::Wrap),
                                )),
                            ),
                    )
                });
                ScrollView::new()
                    .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                    .content(
                        StackPanel::new()
                            .margin(Thickness::new(4.0, 0.0, 12.0, 0.0))
                            .keyed_children(linhas.collect::<Vec<_>>()),
                    )
                    .into()
            }
        };
        Some(
            Border::new()
                .background(Color::argb(0xf2, 0x1c, 0x1c, 0x1c))
                .corner_radius(CANTO)
                .width(360.0)
                .margin(Thickness::new(0.0, 84.0, 16.0, 124.0))
                .padding(Thickness::new(0.0, 12.0, 0.0, 12.0))
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(if matches!(p, Procura::Achadas(_)) {
                    VerticalAlignment::Stretch
                } else {
                    VerticalAlignment::Bottom
                })
                .content(
                    Grid::new().rows([GridLength::Auto, GridLength::STAR]).children((
                        Grid::new().margin(Thickness::new(16.0, 0.0, 8.0, 8.0)).children((
                            texto("Legendas da internet", CORPO)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .foreground(BRANCO),
                            Grid::new()
                                .horizontal_alignment(HorizontalAlignment::Right)
                                .children((botao_icone(
                                    glifo::FECHAR,
                                    "Fechar a busca",
                                    ao(e, Acao::Player(Controle::FecharProcura)),
                                ),)),
                        )),
                        Grid::new().grid_row(1).children((corpo,)),
                    )),
                ),
        )
    }

    /// Controles da janelinha: só o essencial.
    pub(super) fn controles_pequenos(&self, t: &Tocador, e: &Enviar) -> Grid {
        let player = |c| ao(e, Acao::Player(c));
        let pausado = t.estado.fase == Fase::Pausado;
        let nome = t.favorito().nome;
        let topo = Border::new()
            .background(VEU)
            .vertical_alignment(VerticalAlignment::Top)
            .is_hit_test_visible(false)
            .padding(Thickness::xy(12.0, 8.0))
            .content(linha(nome, CORPO).foreground(BRANCO));
        let mut botoes = vec![keyed(
            "pausar",
            botao_icone(
                if pausado { glifo::TOCAR } else { glifo::PAUSAR },
                if pausado { "Reproduzir" } else { "Pausar" },
                player(Controle::Pausar),
            ),
        )];
        if t.estado.duracao.is_some() || t.janela().is_some() {
            botoes.push(keyed(
                "voltar",
                botao_icone(glifo::VOLTAR, "Voltar 10 segundos", player(Controle::Avancar(-10))),
            ));
            botoes.push(keyed(
                "avancar",
                botao_icone(glifo::AVANCAR, "Avançar 10 segundos", player(Controle::Avancar(10))),
            ));
        }
        let fila = || StackPanel::new().orientation(Orientation::Horizontal).spacing(4.0);
        let rodape = Border::new()
            .background(VEU)
            .vertical_alignment(VerticalAlignment::Bottom)
            .padding(Thickness::xy(8.0, 4.0))
            .content(Grid::new().children((
                fila().keyed_children(botoes),
                fila().horizontal_alignment(HorizontalAlignment::Right).children((
                    botao_icone(
                        glifo::VOLTA_GRANDE,
                        "Voltar ao tamanho normal",
                        player(Controle::Janelinha),
                    ),
                    botao_icone(glifo::FECHAR, "Fechar o vídeo", player(Controle::Fechar)),
                )),
            )));
        Grid::new()
            .opacity(if t.visiveis { 1.0 } else { 0.0 })
            .is_hit_test_visible(t.visiveis)
            .children((topo, rodape))
    }

    /// As fontes que dá para tocar de um item.
    pub(super) fn fontes_de(item: &Item) -> Vec<Fonte> {
        match item {
            Item::Canal(c) => tocaveis(&c.fontes),
            Item::Radio(r) => tocaveis(&[nucleo::biblioteca::fonte_radio(r)]),
            Item::Titulo { fontes, .. } => tocaveis(fontes),
            Item::Arquivo { caminho, .. } => vec![nucleo::rede::do_arquivo(caminho)],
        }
    }
}

const ESCALA: f64 = 10_000.0;

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn trecho_e_proxima_fronteira() {
        let t = |parte, inicio, fim| Trecho { parte, inicio, fim };
        let v = [
            t(Parte::Resumo, 0.0, Some(40.0)),
            t(Parte::Abertura, 60.0, Some(150.0)),
            t(Parte::Creditos, 2500.0, None),
        ];
        assert_eq!(onde(&v, 10.0), (Some(0), Some(30.0)));
        assert_eq!(onde(&v, 50.0), (None, Some(10.0)));
        assert_eq!(onde(&v, 149.0), (Some(1), Some(1.0)));
        assert_eq!(onde(&v, 150.0), (None, Some(2350.0)));
        assert_eq!(onde(&v, 2600.0), (Some(2), None));
    }

    #[test]
    fn canal_falha_sozinho_e_filme_pelo_servidor() {
        let arquivo = Item::Arquivo {
            nome: String::new(),
            caminho: "a".into(),
        };
        assert_ne!(falha(&arquivo, "http://a/1"), falha(&arquivo, "http://a/2"));
        assert_eq!(quem(&arquivo, &[]), None);
    }
}
