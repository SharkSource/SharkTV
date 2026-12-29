//! MP4 inteiro (com as tabelas no `moov`) e fragmentado (segmentos de HLS).

use super::legenda::{self, Fala};
use super::ts::idioma;
use super::{Codec, Demux, Pacote, SEGUNDO, Tempo, Trilha, quadros};
use crate::rede::{Arquivo, falha};
use std::io;
use std::sync::Arc;

struct Amostra {
    pos: u64,
    /// Tamanho com o bit mais alto marcando quadro-chave.
    tamanho: u32,
    desloca: i32,
    dts: u64,
}

const CHAVE: u32 = 1 << 31;

struct Faixa {
    id: u32,
    trilha: Arc<Trilha>,
    escala: u64,
    /// Bytes do tamanho de cada unidade; 0 quando o quadro vai como está.
    nal: usize,
    inicio: i64,
    amostras: Vec<Amostra>,
    proxima: usize,
    padrao: Padrao,
}

#[derive(Clone, Copy, Default)]
struct Padrao {
    duracao: u32,
    tamanho: u32,
    marcas: u32,
}

impl Faixa {
    fn tempo(&self, t: i64) -> Tempo {
        (i128::from(t) * i128::from(SEGUNDO) / i128::from(self.escala)) as Tempo
    }

    fn pts(&self, a: &Amostra) -> Tempo {
        self.tempo(a.dts as i64 + i64::from(a.desloca) - self.inicio)
    }

    fn pacote(&self, pts: Tempo, chave: bool, dados: Vec<u8>) -> Pacote {
        let dados = if self.nal > 0 {
            let config: &[u8] = if chave { &self.trilha.config } else { &[] };
            quadros::para_annexb(&dados, self.nal, config)
        } else {
            dados
        };
        Pacote {
            trilha: Arc::clone(&self.trilha),
            pts,
            chave,
            dados,
        }
    }
}

fn u16_em(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(p..p + 2)?.try_into().ok()?))
}

fn u32_em(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(p..p + 4)?.try_into().ok()?))
}

fn u64_em(b: &[u8], p: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(p..p + 8)?.try_into().ok()?))
}

/// Percorre as caixas: tipo, conteúdo e posição do início da caixa.
fn caixas(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8], usize)> {
    let mut p = 0;
    std::iter::from_fn(move || {
        let curto = u32_em(b, p)? as usize;
        let tipo = b.get(p + 4..p + 8)?;
        let (cab, n) = match curto {
            0 => (8, b.len() - p),
            1 => (16, u64_em(b, p + 8)? as usize),
            n => (8, n),
        };
        let fim = p.checked_add(n)?.min(b.len());
        let conteudo = b.get(p + cab..fim)?;
        let inicio = p;
        p = fim;
        Some((tipo, conteudo, inicio))
    })
}

fn caixa<'a>(b: &'a [u8], caminho: &[&[u8; 4]]) -> Option<&'a [u8]> {
    caminho
        .iter()
        .try_fold(b, |b, t| caixas(b).find(|c| c.0 == t.as_slice()).map(|c| c.1))
}

fn ler_moov(moov: &[u8]) -> Vec<Faixa> {
    let mut faixas: Vec<Faixa> = caixas(moov)
        .filter(|c| c.0 == b"trak")
        .filter_map(|c| ler_trak(c.1))
        .collect();
    for (_, t, _) in caixa(moov, &[b"mvex"])
        .into_iter()
        .flat_map(caixas)
        .filter(|c| c.0 == b"trex")
    {
        if let (Some(id), Some(duracao), Some(tamanho), Some(marcas)) =
            (u32_em(t, 4), u32_em(t, 12), u32_em(t, 16), u32_em(t, 20))
            && let Some(f) = faixas.iter_mut().find(|f| f.id == id)
        {
            f.padrao = Padrao {
                duracao,
                tamanho,
                marcas,
            };
        }
    }
    faixas
}

fn ler_trak(trak: &[u8]) -> Option<Faixa> {
    let tkhd = caixa(trak, &[b"tkhd"])?;
    let id = u32_em(tkhd, if *tkhd.first()? == 1 { 20 } else { 12 })?;
    let mdia = caixa(trak, &[b"mdia"])?;
    let mdhd = caixa(mdia, &[b"mdhd"])?;
    let (escala, lingua) = if *mdhd.first()? == 1 {
        (u32_em(mdhd, 20)?, u16_em(mdhd, 32)?)
    } else {
        (u32_em(mdhd, 12)?, u16_em(mdhd, 20)?)
    };
    let stbl = caixa(mdia, &[b"minf", b"stbl"])?;
    let (mut trilha, nal) = ler_stsd(id, caixa(stbl, &[b"stsd"])?)?;
    let letras = [10, 5, 0].map(|d| (lingua >> d & 31) as u8 + 0x60);
    trilha.nome = idioma(&letras);
    // A lista de edição diz em que ponto da faixa o vídeo começa.
    let inicio = caixa(trak, &[b"edts", b"elst"])
        .and_then(|e| {
            let longa = *e.first()? == 1;
            (0..(u32_em(e, 4)? as usize).min(e.len() / 12)).find_map(|i| {
                let t = if longa {
                    u64_em(e, 8 + i * 20 + 8)? as i64
                } else {
                    i64::from(u32_em(e, 8 + i * 12 + 4)? as i32)
                };
                (0..1 << 48).contains(&t).then_some(t)
            })
        })
        .unwrap_or(0);
    Some(Faixa {
        id,
        trilha: Arc::new(trilha),
        escala: u64::from(escala.max(1)),
        nal,
        inicio,
        amostras: ler_tabelas(stbl).unwrap_or_default(),
        proxima: 0,
        padrao: Padrao::default(),
    })
}

fn ler_stsd(id: u32, stsd: &[u8]) -> Option<(Trilha, usize)> {
    let (tipo, e, _) = caixas(stsd.get(8..)?).next()?;
    let video = |codec, caixa_config: &[u8; 4]| -> Option<(Trilha, usize)> {
        let config = caixa(e.get(78..)?, &[caixa_config]);
        let (config, nal) = match codec {
            Codec::H264 => quadros::avcc(config?)?,
            Codec::Hevc => quadros::hvcc(config?)?,
            _ => (Vec::new(), 0),
        };
        Some((
            Trilha {
                config,
                largura: u32::from(u16_em(e, 24)?),
                altura: u32::from(u16_em(e, 26)?),
                ..Trilha::nova(id, codec)
            },
            nal,
        ))
    };
    let audio = |codec, config: Vec<u8>| -> Option<(Trilha, usize)> {
        let (taxa, canais) = if codec == Codec::Aac {
            quadros::config_aac(&config)?
        } else {
            (u32_em(e, 24)? >> 16, u32::from(u16_em(e, 16)?))
        };
        Some((
            Trilha {
                config,
                taxa,
                canais,
                ..Trilha::nova(id, codec)
            },
            0,
        ))
    };
    match tipo {
        b"avc1" | b"avc3" => video(Codec::H264, b"avcC"),
        b"hvc1" | b"hev1" => video(Codec::Hevc, b"hvcC"),
        b"av01" => video(Codec::Av1, b"av1C"),
        b"vp09" => video(Codec::Vp9, b"vpcC"),
        b"mp4a" => {
            // Arquivos do QuickTime põem 16 ou 36 bytes a mais antes das caixas.
            let extra = [0, 16, 36][usize::from(u16_em(e, 8)?.min(2))];
            let resto = e.get(28 + extra..)?;
            let esds = caixa(resto, &[b"esds"]).or_else(|| caixa(resto, &[b"wave", b"esds"]))?;
            let (objeto, config) = ler_esds(esds.get(4..)?)?;
            match objeto {
                0x69 | 0x6B => audio(Codec::Mp3, Vec::new()),
                _ => audio(Codec::Aac, config),
            }
        }
        b".mp3" => audio(Codec::Mp3, Vec::new()),
        b"ac-3" => audio(Codec::Ac3, Vec::new()),
        b"ec-3" => audio(Codec::Eac3, Vec::new()),
        b"dtsc" | b"dtsh" | b"dtsl" => audio(Codec::Dts, Vec::new()),
        b"mlpa" => audio(Codec::TrueHd, Vec::new()),
        b"Opus" => audio(Codec::Opus, Vec::new()),
        b"tx3g" => Some((Trilha::nova(id, Codec::Texto), 0)),
        _ => None,
    }
}

/// Tipo do objeto e configuração do decodificador, dentro dos descritores aninhados.
fn ler_esds(mut b: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut objeto = 0;
    loop {
        let marca = *b.first()?;
        let mut n = 0usize;
        let mut p = 1;
        loop {
            let x = *b.get(p)?;
            n = n << 7 | usize::from(x & 127);
            p += 1;
            if x & 128 == 0 {
                break;
            }
        }
        let d = b.get(p..)?;
        b = match marca {
            3 => d.get(3..)?,
            4 => {
                objeto = *d.first()?;
                match d.get(13..) {
                    Some(r) if n > 13 => r,
                    _ => return Some((objeto, Vec::new())),
                }
            }
            5 => return Some((objeto, d.get(..n)?.to_vec())),
            _ => return Some((objeto, Vec::new())),
        };
    }
}

/// Mais do que um dia inteiro de quadros: acima disto, a tabela está estragada.
const MAXIMO_AMOSTRAS: usize = 8_000_000;

fn ler_tabelas(stbl: &[u8]) -> Option<Vec<Amostra>> {
    let stsz = caixa(stbl, &[b"stsz"])?;
    let (fixo, total) = (u32_em(stsz, 4)?, u32_em(stsz, 8)? as usize);
    if total > MAXIMO_AMOSTRAS || fixo == 0 && stsz.len() < 12 + total * 4 {
        return None;
    }
    let mut v = Vec::with_capacity(total);
    // Posição de cada amostra: blocos (stco/co64) com N amostras cada (stsc).
    let stsc = caixa(stbl, &[b"stsc"])?;
    let (stco, largo) = match caixa(stbl, &[b"co64"]) {
        Some(c) => (c, true),
        None => (caixa(stbl, &[b"stco"])?, false),
    };
    let grupos = u32_em(stsc, 4)? as usize;
    let blocos = u32_em(stco, 4)? as usize;
    let mut grupo = 0;
    'blocos: for bloco in 0..blocos {
        while grupo + 1 < grupos && u32_em(stsc, 8 + (grupo + 1) * 12)? as usize <= bloco + 1 {
            grupo += 1;
        }
        let mut pos = if largo {
            u64_em(stco, 8 + bloco * 8)?
        } else {
            u64::from(u32_em(stco, 8 + bloco * 4)?)
        };
        for _ in 0..u32_em(stsc, 8 + grupo * 12 + 4)? {
            if v.len() == total {
                break 'blocos;
            }
            let tamanho = if fixo > 0 {
                fixo
            } else {
                u32_em(stsz, 12 + v.len() * 4)?
            };
            v.push(Amostra {
                pos,
                tamanho,
                desloca: 0,
                dts: 0,
            });
            pos = pos.checked_add(u64::from(tamanho))?;
        }
    }
    let mut i = 0;
    let mut dts = 0;
    let stts = caixa(stbl, &[b"stts"])?;
    for e in stts.get(8..)?.chunks_exact(8).take(u32_em(stts, 4)? as usize) {
        for _ in 0..u32_em(e, 0)? {
            let Some(a) = v.get_mut(i) else { break };
            a.dts = dts;
            dts += u64::from(u32_em(e, 4)?);
            i += 1;
        }
    }
    if let Some(ctts) = caixa(stbl, &[b"ctts"]) {
        i = 0;
        for e in ctts.get(8..)?.chunks_exact(8).take(u32_em(ctts, 4)? as usize) {
            for _ in 0..u32_em(e, 0)? {
                let Some(a) = v.get_mut(i) else { break };
                a.desloca = u32_em(e, 4)? as i32;
                i += 1;
            }
        }
    }
    match caixa(stbl, &[b"stss"]) {
        Some(stss) => {
            for n in stss.get(8..)?.chunks_exact(4).take(u32_em(stss, 4)? as usize) {
                if let Some(a) = (u32_em(n, 0)? as usize).checked_sub(1).and_then(|i| v.get_mut(i)) {
                    a.tamanho |= CHAVE;
                }
            }
        }
        None => v.iter_mut().for_each(|a| a.tamanho |= CHAVE),
    }
    Some(v)
}

pub struct Mp4 {
    arquivo: Arquivo,
    faixas: Vec<Faixa>,
    audio: Option<u32>,
    legenda: Option<u32>,
    /// Conexão à parte para legendas gravadas longe do vídeo.
    longe: Arquivo,
    falas: Vec<Fala>,
    duracao: Tempo,
}

/// Áudio e vídeo gravados longe um do outro: acima disto, lê primeiro o que está atrasado.
const DISTANCIA: Tempo = 3 * SEGUNDO;

impl Mp4 {
    pub fn abrir(mut arquivo: Arquivo) -> io::Result<Self> {
        let mut p = 0;
        let moov = loop {
            if arquivo.tamanho() < 8 || p > arquivo.tamanho() - 8 {
                return Err(falha("arquivo MP4 sem índice"));
            }
            let c = arquivo.ler_exato(p, 16.min((arquivo.tamanho() - p) as usize))?;
            let (cab, n) = match u32_em(&c, 0).unwrap() {
                1 => (16, u64_em(&c, 8).unwrap_or(0)),
                0 => (8, arquivo.tamanho() - p),
                n => (8, u64::from(n)),
            };
            if &c[4..8] == b"moov" {
                if n > 128 * 1024 * 1024 {
                    return Err(falha("índice do MP4 grande demais"));
                }
                break arquivo.ler_exato(p + cab, (n.saturating_sub(cab)) as usize)?;
            }
            if n < cab {
                return Err(falha("arquivo MP4 com defeito"));
            }
            p = p.saturating_add(n);
        };
        let mut faixas = ler_moov(&moov);
        faixas.retain(|f| !f.amostras.is_empty());
        if faixas.iter().all(|f| f.trilha.codec == Codec::Texto) {
            return Err(falha("nenhum formato conhecido neste MP4"));
        }
        let duracao = faixas
            .iter()
            .filter(|f| f.trilha.codec != Codec::Texto)
            .filter_map(|f| f.amostras.last().map(|a| f.pts(a)))
            .max()
            .unwrap_or(0);
        Ok(Self {
            longe: arquivo.outro(),
            arquivo,
            faixas,
            audio: None,
            legenda: None,
            falas: Vec::new(),
            duracao,
        })
    }

    fn ativas(&self) -> impl Iterator<Item = (usize, &Faixa)> {
        let video = self.faixas.iter().position(|f| f.trilha.codec.eh_video());
        let audio = self
            .faixas
            .iter()
            .position(|f| Some(f.id) == self.audio)
            .or_else(|| self.faixas.iter().position(|f| f.trilha.codec.eh_som()));
        let legenda = self.faixas.iter().position(|f| Some(f.id) == self.legenda);
        self.faixas
            .iter()
            .enumerate()
            .filter(move |(i, _)| [video, audio, legenda].contains(&Some(*i)))
    }
}

impl Demux for Mp4 {
    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        self.faixas
            .iter()
            .filter(|f| f.trilha.codec != Codec::Texto)
            .map(|f| Arc::clone(&f.trilha))
            .collect()
    }

    fn proximo(&mut self) -> io::Result<Option<Pacote>> {
        loop {
            let prontas: Vec<(usize, u64, Tempo)> = self
                .ativas()
                .filter_map(|(i, f)| f.amostras.get(f.proxima).map(|a| (i, a.pos, f.tempo(a.dts as i64))))
                .collect();
            let texto = |i: usize| self.faixas[i].trilha.codec == Codec::Texto;
            if prontas.iter().all(|p| texto(p.0)) {
                return Ok(None);
            }
            let por_lugar = *prontas.iter().min_by_key(|p| p.1).unwrap();
            let atrasada = *prontas.iter().min_by_key(|p| p.2).unwrap();
            let i = if por_lugar.2 - atrasada.2 > DISTANCIA {
                atrasada.0
            } else {
                por_lugar.0
            };
            if texto(i) {
                self.ler_fala(i, i != por_lugar.0)?;
                continue;
            }
            let f = &mut self.faixas[i];
            let a = &f.amostras[f.proxima];
            let dados = self.arquivo.ler_exato(a.pos, (a.tamanho & !CHAVE) as usize)?;
            f.proxima += 1;
            let a = &f.amostras[f.proxima - 1];
            return Ok(Some(f.pacote(f.pts(a), a.tamanho & CHAVE != 0, dados)));
        }
    }

    fn buscar(&mut self, t: Tempo) -> io::Result<bool> {
        let mut alvo = t;
        if let Some(v) = self.faixas.iter_mut().find(|f| f.trilha.codec.eh_video()) {
            let mut i = v.amostras.partition_point(|a| v.tempo(a.dts as i64 - v.inicio) <= t);
            while i > 0 && v.amostras.get(i).is_none_or(|a| a.tamanho & CHAVE == 0 || v.pts(a) > t) {
                i -= 1;
            }
            v.proxima = i;
            alvo = v.pts(&v.amostras[i]);
        }
        for f in self.faixas.iter_mut().filter(|f| !f.trilha.codec.eh_video()) {
            f.proxima = f.amostras.partition_point(|a| f.pts(a) < alvo);
            // A fala que já estava na tela neste ponto também conta.
            if f.trilha.codec == Codec::Texto {
                f.proxima = f.proxima.saturating_sub(1);
            }
        }
        Ok(true)
    }

    fn duracao(&self) -> Option<Tempo> {
        Some(self.duracao)
    }

    fn escolher_audio(&mut self, id: u32) {
        let antes = self
            .ativas()
            .filter_map(|(_, f)| f.amostras.get(f.proxima).map(|a| f.pts(a)))
            .min();
        self.audio = Some(id);
        if let (Some(t), Some(f)) = (antes, self.faixas.iter_mut().find(|f| f.id == id)) {
            f.proxima = f.amostras.partition_point(|a| f.pts(a) < t);
        }
    }

    fn legendas(&self) -> Vec<(u32, String)> {
        self.faixas
            .iter()
            .filter(|f| f.trilha.codec == Codec::Texto)
            .map(|f| (f.id, f.trilha.nome.clone()))
            .collect()
    }

    fn escolher_legenda(&mut self, id: Option<u32>) -> bool {
        self.legenda = id;
        id.is_some()
    }

    fn falas(&mut self) -> Vec<Fala> {
        std::mem::take(&mut self.falas)
    }
}

impl Mp4 {
    fn ler_fala(&mut self, i: usize, longe: bool) -> io::Result<()> {
        let f = &mut self.faixas[i];
        let a = &f.amostras[f.proxima];
        let (pos, tamanho, inicio) = (a.pos, (a.tamanho & !CHAVE) as usize, f.pts(a));
        let fim = f.amostras.get(f.proxima + 1).map_or(inicio + 5 * SEGUNDO, |a| f.pts(a));
        f.proxima += 1;
        // Amostra só com o tamanho é o intervalo entre duas falas.
        if tamanho > 2 {
            let arquivo = if longe { &mut self.longe } else { &mut self.arquivo };
            let texto = legenda::do_mp4(&arquivo.ler_exato(pos, tamanho)?);
            if !texto.is_empty() {
                self.falas.push(Fala { inicio, fim, texto });
            }
        }
        Ok(())
    }
}

/// Segmentos fragmentados: um `moov` de abertura e depois pares `moof` + `mdat`.
#[derive(Default)]
pub struct Fragmentos {
    faixas: Vec<Faixa>,
}

impl Fragmentos {
    pub fn abertura(&mut self, b: &[u8]) {
        if let Some(moov) = caixa(b, &[b"moov"]) {
            self.faixas = ler_moov(moov);
            self.faixas.retain(|f| f.trilha.codec != Codec::Texto);
        }
    }

    pub fn trilhas(&self) -> Vec<Arc<Trilha>> {
        self.faixas.iter().map(|f| Arc::clone(&f.trilha)).collect()
    }

    /// Quadros do segmento em ordem de tempo, com a marca ainda sem ajuste.
    pub fn segmento(&mut self, b: &[u8]) -> Vec<Pacote> {
        let mut saida = Vec::new();
        // Cada byte é de um quadro só: um segmento forjado não pode repetir o mesmo pedaço sem fim.
        let mut resta = b.len();
        self.abertura(b);
        for (_, moof, inicio) in caixas(b).filter(|c| c.0 == b"moof") {
            for (_, traf, _) in caixas(moof).filter(|c| c.0 == b"traf") {
                _ = self.traf(b, traf, inicio, &mut resta, &mut saida);
            }
        }
        saida.sort_by_key(|(dts, _)| *dts);
        saida.into_iter().map(|(_, p)| p).collect()
    }

    fn traf(
        &self,
        b: &[u8],
        traf: &[u8],
        moof: usize,
        resta: &mut usize,
        saida: &mut Vec<(Tempo, Pacote)>,
    ) -> Option<()> {
        let tfhd = caixa(traf, &[b"tfhd"])?;
        let marcas = u32_em(tfhd, 0)? & 0xFF_FFFF;
        let faixa = self.faixas.iter().find(|f| Some(f.id) == u32_em(tfhd, 4))?;
        let mut p = 8;
        let mut campo = |bit: u32, largura: usize| {
            (marcas & bit != 0).then(|| {
                p += largura;
                p - largura
            })
        };
        let base = campo(1, 8).and_then(|p| u64_em(tfhd, p)).map_or(moof, |v| v as usize);
        campo(2, 4);
        let mut padrao = faixa.padrao;
        for (bit, valor) in [
            (8, &mut padrao.duracao),
            (16, &mut padrao.tamanho),
            (32, &mut padrao.marcas),
        ] {
            if let Some(v) = campo(bit, 4).and_then(|p| u32_em(tfhd, p)) {
                *valor = v;
            }
        }
        let tfdt = caixa(traf, &[b"tfdt"])?;
        let mut dts = if *tfdt.first()? == 1 {
            u64_em(tfdt, 4)?
        } else {
            u64::from(u32_em(tfdt, 4)?)
        } as i64;
        let mut pos = base;
        for (_, trun, _) in caixas(traf).filter(|c| c.0 == b"trun") {
            let marcas = u32_em(trun, 0)? & 0xFF_FFFF;
            let mut p = 8;
            let mut le = |sim: bool| {
                if !sim {
                    return Some(None);
                }
                p += 4;
                u32_em(trun, p - 4).map(Some)
            };
            if let Some(d) = le(marcas & 1 != 0)? {
                pos = base.checked_add_signed(d as i32 as isize)?;
            }
            let primeira = le(marcas & 4 != 0)?;
            for i in 0..u32_em(trun, 4)? {
                let duracao = le(marcas & 0x100 != 0)?.unwrap_or(padrao.duracao);
                let tamanho = le(marcas & 0x200 != 0)?.unwrap_or(padrao.tamanho) as usize;
                let m = le(marcas & 0x400 != 0)?
                    .or(primeira.filter(|_| i == 0))
                    .unwrap_or(padrao.marcas);
                let desloca = le(marcas & 0x800 != 0)?.unwrap_or(0) as i32;
                *resta = resta.checked_sub(tamanho.max(1))?;
                let dados = b.get(pos..pos.checked_add(tamanho)?)?.to_vec();
                let pts = faixa.tempo(dts.wrapping_add(i64::from(desloca)).wrapping_sub(faixa.inicio));
                saida.push((faixa.tempo(dts), faixa.pacote(pts, m & 0x1_0000 == 0, dados)));
                pos += tamanho;
                dts = dts.wrapping_add(i64::from(duracao));
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn feita(tipo: &[u8; 4], partes: &[&[u8]]) -> Vec<u8> {
        let corpo = partes.concat();
        [&(corpo.len() as u32 + 8).to_be_bytes(), &tipo[..], &corpo].concat()
    }

    #[test]
    fn caixas_estragadas_nao_derrubam() {
        // Vazias, onde o primeiro byte diz a versão.
        assert!(ler_trak(&feita(b"tkhd", &[])).is_none());
        let tkhd = feita(b"tkhd", &[&[0; 16]]);
        assert!(ler_trak(&[tkhd, feita(b"mdia", &[&feita(b"mdhd", &[])])].concat()).is_none());
        // Quatro bilhões de quadros de um byte.
        let stsz = feita(b"stsz", &[&[0; 4], &1u32.to_be_bytes(), &[0xFF; 4]]);
        assert!(ler_tabelas(&stsz).is_none());
        // Tamanho que passa do fim do arquivo.
        assert!(
            Mp4::abrir(Arquivo::da_memoria(&[
                0, 0, 0, 1, b'f', b'r', b'e', b'e', 255, 255, 255, 255, 255, 255, 255, 255
            ]))
            .is_err()
        );
    }

    #[test]
    fn segmento_forjado_tem_fim() {
        let mut f = Fragmentos {
            faixas: vec![Faixa {
                id: 1,
                trilha: Arc::new(Trilha::nova(1, Codec::Aac)),
                escala: 1000,
                nal: 0,
                inicio: 0,
                amostras: Vec::new(),
                proxima: 0,
                padrao: Padrao::default(),
            }],
        };
        let numero = |n: u32| n.to_be_bytes();
        // `quantos` quadros de `tamanho` bytes, sempre a partir do mesmo lugar.
        let mut quadros = |blocos: usize, quantos: u32, tamanho: u32| {
            let tfhd = feita(b"tfhd", &[&numero(16), &numero(1), &numero(tamanho)]);
            let tfdt = feita(b"tfdt", &[&numero(0), &numero(0)]);
            let trun = feita(b"trun", &[&numero(1), &numero(quantos), &numero(0)]).repeat(blocos);
            let moof = feita(b"moof", &[&feita(b"traf", &[&tfhd, &tfdt, &trun])]);
            let b = [moof, feita(b"mdat", &[&[7; 1000]])].concat();
            (f.segmento(&b).len(), b.len())
        };
        assert_eq!(quadros(1, 10, 100).0, 10);
        // Quatro bilhões de quadros vazios, e o mesmo pedaço repetido mil vezes.
        let (n, bytes) = quadros(1, u32::MAX, 0);
        assert!(n <= bytes);
        let (n, bytes) = quadros(1000, 1, 1000);
        assert!(n * 1000 <= bytes);
    }

    #[test]
    fn legenda_dentro_do_video() {
        let mut m = Mp4::abrir(Arquivo::da_memoria(include_bytes!("../../tests/dados/legenda.mp4"))).unwrap();
        let legendas = m.legendas();
        assert_eq!(legendas.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["Português"]);
        assert!(m.escolher_legenda(Some(legendas[0].0)));
        let ler = |m: &mut Mp4| {
            let (mut falas, mut quadros) = (Vec::new(), 0);
            while let Some(p) = m.proximo().unwrap() {
                assert!(p.trilha.codec != Codec::Texto);
                quadros += usize::from(p.trilha.codec.eh_video());
                falas.append(&mut m.falas());
            }
            falas.append(&mut m.falas());
            (falas, quadros)
        };
        let (falas, quadros) = ler(&mut m);
        assert_eq!(quadros, 28);
        assert_eq!(falas.len(), 2);
        let perto = |t: Tempo, s: f64| (t as f64 / SEGUNDO as f64 - s).abs() < 0.03;
        assert_eq!(
            (falas[0].texto.as_str(), falas[1].texto.as_str()),
            ("Olá & bom dia", "Segunda\nlinha")
        );
        assert!(perto(falas[0].inicio, 0.5) && perto(falas[0].fim, 1.5) && perto(falas[1].inicio, 2.0));
        // De volta ao começo, a legenda é lida de novo.
        assert!(m.buscar(0).unwrap());
        assert_eq!(ler(&mut m).0.len(), 2);
    }
}
