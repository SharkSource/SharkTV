//! Cabeçalhos de quadros: AAC (ADTS), MP3 e AC-3, e unidades H.264/HEVC.

use super::Codec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quadro {
    /// Tamanho total, com o cabeçalho.
    pub tamanho: usize,
    /// Bytes de cabeçalho que não vão ao decodificador.
    pub cabecalho: usize,
    pub taxa: u32,
    pub canais: u32,
    pub amostras: u32,
    pub config: [u8; 2],
}

const TAXAS_AAC: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

pub fn ler(codec: Codec, b: &[u8]) -> Option<Quadro> {
    match codec {
        Codec::Aac => adts(b),
        Codec::Mp3 => mp3(b),
        Codec::Ac3 | Codec::Eac3 => ac3(b),
        _ => None,
    }
}

pub fn adts(b: &[u8]) -> Option<Quadro> {
    if b.len() < 7 || b[0] != 0xFF || b[1] & 0xF6 != 0xF0 {
        return None;
    }
    let indice = b[2] >> 2 & 15;
    let taxa = *TAXAS_AAC.get(indice as usize)?;
    let canais = (b[2] & 1) << 2 | b[3] >> 6;
    let tamanho = usize::from(b[3] & 3) << 11 | usize::from(b[4]) << 3 | usize::from(b[5]) >> 5;
    let cabecalho = if b[1] & 1 == 1 { 7 } else { 9 };
    let objeto = (b[2] >> 6) + 1;
    (tamanho > cabecalho).then_some(Quadro {
        tamanho,
        cabecalho,
        taxa,
        canais: if canais == 7 { 8 } else { u32::from(canais.max(1)) },
        amostras: 1024,
        config: [objeto << 3 | indice >> 1, indice << 7 | canais << 3],
    })
}

/// Taxa e canais de um AudioSpecificConfig.
pub fn config_aac(c: &[u8]) -> Option<(u32, u32)> {
    let v = u32::from_be_bytes([
        *c.first()?,
        *c.get(1)?,
        *c.get(2).unwrap_or(&0),
        *c.get(3).unwrap_or(&0),
    ]);
    let indice = v >> 23 & 15;
    if indice == 15 {
        let v = u64::from(v) << 8 | u64::from(*c.get(4)?);
        return Some(((v >> 7 & 0xFF_FFFF) as u32, (v >> 3 & 15) as u32));
    }
    Some((*TAXAS_AAC.get(indice as usize)?, v >> 19 & 15))
}

pub fn mp3(b: &[u8]) -> Option<Quadro> {
    if b.len() < 4 || b[0] != 0xFF || b[1] & 0xE0 != 0xE0 {
        return None;
    }
    let versao = b[1] >> 3 & 3; // 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5
    let camada = 4 - (b[1] >> 1 & 3); // 4 é inválida
    let (bits, taxa) = (usize::from(b[2] >> 4), usize::from(b[2] >> 2 & 3));
    if versao == 1 || camada == 4 || camada == 1 || bits == 0 || bits == 15 || taxa == 3 {
        return None;
    }
    const M1L2: [u32; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
    const M1L3: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const M2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let kbps = match (versao, camada) {
        (3, 2) => M1L2[bits],
        (3, _) => M1L3[bits],
        _ => M2[bits],
    };
    let taxa = [44100, 48000, 32000][taxa] >> [2, 0, 1, 0][usize::from(versao)];
    let amostras = if versao != 3 && camada == 3 { 576 } else { 1152 };
    Some(Quadro {
        tamanho: (amostras / 8 * kbps * 1000 / taxa + u32::from(b[2] >> 1 & 1)) as usize,
        cabecalho: 0,
        taxa,
        canais: if b[3] >> 6 == 3 { 1 } else { 2 },
        amostras,
        config: [0; 2],
    })
}

pub fn ac3(b: &[u8]) -> Option<Quadro> {
    if b.len() < 7 || b[0] != 0x0B || b[1] != 0x77 {
        return None;
    }
    let canais = |modo: u8, grave: bool| [2, 1, 2, 3, 3, 4, 4, 5][usize::from(modo)] + u32::from(grave);
    if b[5] >> 3 > 10 {
        let tamanho = (usize::from(b[2] & 7) << 8 | usize::from(b[3])) * 2 + 2;
        let codigo = b[4] >> 6;
        let (taxa, blocos) = if codigo == 3 {
            (*[24000, 22050, 16000].get(usize::from(b[4] >> 4 & 3))?, 6)
        } else {
            (
                [48000, 44100, 32000][usize::from(codigo)],
                [1, 2, 3, 6][usize::from(b[4] >> 4 & 3)],
            )
        };
        return Some(Quadro {
            tamanho,
            cabecalho: 0,
            taxa,
            canais: canais(b[4] >> 1 & 7, b[4] & 1 == 1),
            // Zero: canais a mais do quadro anterior (7.1), que já toca completo em 5.1.
            amostras: if b[2] >> 6 == 1 { 0 } else { blocos * 256 },
            config: [0; 2],
        });
    }
    const KBPS: [usize; 19] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
    ];
    let codigo = usize::from(b[4] & 63);
    let kbps = *KBPS.get(codigo / 2)?;
    let (taxa, palavras) = match b[4] >> 6 {
        0 => (48000, kbps * 2),
        1 => (44100, kbps * 320 / 147 + codigo % 2),
        2 => (32000, kbps * 3),
        _ => return None,
    };
    let modo = b[6] >> 5;
    let mut bit = 3;
    if modo & 1 == 1 && modo != 1 {
        bit += 2;
    }
    if modo & 4 != 0 {
        bit += 2;
    }
    if modo == 2 {
        bit += 2;
    }
    let grave = (u16::from(b[6]) << 8 | u16::from(*b.get(7).unwrap_or(&0))) >> (15 - bit) & 1 == 1;
    Some(Quadro {
        tamanho: palavras * 2,
        cabecalho: 0,
        taxa,
        canais: canais(modo, grave),
        amostras: 1536,
        config: [0; 2],
    })
}

/// O quadro começa uma sequência que pode ser decodificada sozinha.
pub fn eh_chave(codec: Codec, b: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < b.len() {
        if b[i + 2] > 1 {
            i += 3;
        } else if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            let n = b[i + 3];
            match codec {
                Codec::H264 => match n & 31 {
                    5 | 7 => return true,
                    1 => return false,
                    _ => {}
                },
                Codec::Hevc => match n >> 1 & 63 {
                    16..=21 | 32..=34 => return true,
                    0..=9 => return false,
                    _ => {}
                },
                Codec::Mpeg2 => match n {
                    0xB3 => return true,
                    1..=0xAF => return false,
                    _ => {}
                },
                _ => return true,
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

const INICIO: [u8; 4] = [0, 0, 0, 1];

/// Troca o tamanho antes de cada unidade pelo código de início. `config` entra na frente.
pub fn para_annexb(dados: &[u8], largura_tamanho: usize, config: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(dados.len() + config.len() + 16);
    v.extend(config);
    let mut p = dados;
    while p.len() > largura_tamanho {
        let n = p[..largura_tamanho]
            .iter()
            .fold(0usize, |a, &b| a << 8 | usize::from(b));
        p = &p[largura_tamanho..];
        let n = n.min(p.len());
        v.extend(INICIO);
        v.extend(&p[..n]);
        p = &p[n..];
    }
    v
}

/// `avcC`: SPS e PPS com código de início, e quantos bytes tem o tamanho de cada unidade.
pub fn avcc(c: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut v = Vec::new();
    let mut p = 6;
    let mut quantos = c.get(5)? & 31;
    for lista in 0..2 {
        for _ in 0..quantos {
            let n = usize::from(u16::from_be_bytes([*c.get(p)?, *c.get(p + 1)?]));
            v.extend(INICIO);
            v.extend(c.get(p + 2..p + 2 + n)?);
            p += 2 + n;
        }
        if lista == 0 {
            quantos = *c.get(p)?;
            p += 1;
        }
    }
    Some((v, usize::from(c[4] & 3) + 1))
}

/// `hvcC`: VPS, SPS e PPS com código de início.
pub fn hvcc(c: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut v = Vec::new();
    let mut p = 23;
    for _ in 0..*c.get(22)? {
        let quantos = u16::from_be_bytes([*c.get(p + 1)?, *c.get(p + 2)?]);
        p += 3;
        for _ in 0..quantos {
            let n = usize::from(u16::from_be_bytes([*c.get(p)?, *c.get(p + 1)?]));
            v.extend(INICIO);
            v.extend(c.get(p + 2..p + 2 + n)?);
            p += 2 + n;
        }
    }
    Some((v, usize::from(c[21] & 3) + 1))
}

/// Unidades H.264/HEVC entre os códigos de início.
pub fn unidades(b: &[u8]) -> Vec<&[u8]> {
    let mut v = Vec::new();
    let mut comeco = None;
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i + 2] > 1 {
            i += 3;
        } else if b[i..i + 3] == [0, 0, 1] {
            v.extend(comeco.map(|c| &b[c..i]));
            i += 3;
            comeco = Some(i);
        } else {
            i += 1;
        }
    }
    v.extend(comeco.map(|c| &b[c..]));
    for u in &mut v {
        // Zeros de enchimento antes do próximo código de início.
        let n = u.iter().rposition(|x| *x != 0).map_or(0, |p| p + 1);
        *u = &u[..n];
    }
    v.retain(|u| !u.is_empty());
    v
}

/// Tipo da unidade.
fn tipo(codec: Codec, u: &[u8]) -> u8 {
    if codec == Codec::Hevc {
        u[0] >> 1 & 63
    } else {
        u[0] & 31
    }
}

/// Cabeçalhos do vídeo que vieram dentro deste quadro.
pub fn cabecalhos(codec: Codec, dados: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    match codec {
        Codec::H264 | Codec::Hevc => {
            for u in unidades(dados) {
                let t = tipo(codec, u);
                if matches!((codec, t), (Codec::H264, 7 | 8) | (Codec::Hevc, 32..=34)) {
                    v.extend(INICIO);
                    v.extend(u);
                }
            }
        }
        Codec::Mpeg2 => {
            // Da sequência até o primeiro grupo ou imagem.
            let marca = |de: usize, quais: &[u8]| {
                (de..dados.len().saturating_sub(3))
                    .find(|&i| dados[i..i + 3] == [0, 0, 1] && quais.contains(&dados[i + 3]))
            };
            if let Some(a) = marca(0, &[0xB3]) {
                let b = marca(a + 4, &[0xB8, 0x00]).unwrap_or(dados.len());
                v.extend(&dados[a..b]);
            }
        }
        _ => {}
    }
    v
}

/// O que o cabeçalho diz da imagem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Medida {
    pub largura: u32,
    pub altura: u32,
    /// Formato de cor e bits por ponto, menos 8.
    cor: (u8, u8, u8),
}

struct Bits<'a> {
    b: &'a [u8],
    p: usize,
}

impl Bits<'_> {
    fn um(&mut self) -> Option<u32> {
        let v = self.b.get(self.p / 8)? >> (7 - self.p % 8) & 1;
        self.p += 1;
        Some(v.into())
    }

    fn n(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0u32, |a, _| Some(a << 1 | self.um()?))
    }

    /// Número sem sinal de tamanho variável (Exp-Golomb).
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.um()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.n(zeros)?)
    }

    fn se(&mut self) -> Option<i32> {
        let v = self.ue()?;
        Some(if v & 1 == 1 {
            (v / 2 + 1) as i32
        } else {
            -((v / 2) as i32)
        })
    }
}

/// Tira o byte 3 posto para o conteúdo não parecer um código de início.
fn sem_enchimento(u: &[u8]) -> Vec<u8> {
    let mut v: Vec<u8> = Vec::with_capacity(u.len());
    let mut zeros = 0;
    for &x in u {
        if zeros >= 2 && x == 3 {
            zeros = 0;
            continue;
        }
        zeros = if x == 0 { zeros + 1 } else { 0 };
        v.push(x);
    }
    v
}

pub fn medida(codec: Codec, config: &[u8]) -> Option<Medida> {
    let sps = |t: u8| {
        unidades(config)
            .into_iter()
            .find(|u| tipo(codec, u) == t)
            .map(sem_enchimento)
    };
    match codec {
        Codec::H264 => medida_h264(&sps(7)?),
        Codec::Hevc => medida_hevc(&sps(33)?),
        Codec::Mpeg2 => {
            let c = config.get(4..8)?;
            Some(Medida {
                largura: u32::from(c[0]) << 4 | u32::from(c[1]) >> 4,
                altura: u32::from(c[1] & 15) << 8 | u32::from(c[2]),
                cor: (1, 0, 0),
            })
        }
        _ => None,
    }
    .filter(|m| m.largura > 0 && m.altura > 0)
}

fn medida_h264(sps: &[u8]) -> Option<Medida> {
    let perfil = *sps.get(1)?;
    let mut b = Bits { b: sps, p: 32 };
    b.ue()?;
    let mut cor = (1, 0, 0);
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&perfil) {
        cor.0 = b.ue()? as u8;
        if cor.0 == 3 {
            b.um()?;
        }
        cor.1 = b.ue()? as u8;
        cor.2 = b.ue()? as u8;
        b.um()?;
        if b.um()? == 1 {
            for i in 0..if cor.0 == 3 { 12 } else { 8 } {
                if b.um()? == 0 {
                    continue;
                }
                let (mut ultimo, mut proximo) = (8, 8);
                for _ in 0..if i < 6 { 16 } else { 64 } {
                    if proximo != 0 {
                        proximo = (ultimo + b.se()?).rem_euclid(256);
                    }
                    if proximo != 0 {
                        ultimo = proximo;
                    }
                }
            }
        }
    }
    b.ue()?;
    match b.ue()? {
        0 => _ = b.ue()?,
        1 => {
            b.um()?;
            b.se()?;
            b.se()?;
            for _ in 0..b.ue()?.min(255) {
                b.se()?;
            }
        }
        _ => {}
    }
    b.ue()?;
    b.um()?;
    let largura = (b.ue()? + 1).checked_mul(16)?;
    let mapas = b.ue()? + 1;
    let quadros = b.um()?;
    if quadros == 0 {
        b.um()?;
    }
    b.um()?;
    let altura = mapas.checked_mul(16 * (2 - quadros))?;
    let mut corte = [0; 4];
    if b.um()? == 1 {
        for c in &mut corte {
            *c = b.ue()?;
        }
    }
    let x = if matches!(cor.0, 1 | 2) { 2 } else { 1 };
    let y = if cor.0 == 1 { 2 } else { 1 } * (2 - quadros);
    Some(Medida {
        largura: largura.checked_sub(corte[0].checked_add(corte[1])?.checked_mul(x)?)?,
        altura: altura.checked_sub(corte[2].checked_add(corte[3])?.checked_mul(y)?)?,
        cor,
    })
}

fn medida_hevc(sps: &[u8]) -> Option<Medida> {
    let camadas = usize::from(sps.get(2)? >> 1 & 7);
    // Perfil geral: 12 bytes depois do cabeçalho de 2 e do primeiro byte.
    let mut b = Bits { b: sps, p: 15 * 8 };
    if camadas > 0 {
        let mut extra = 0;
        for i in 0..8 {
            let (perfil, nivel) = (b.um()?, b.um()?);
            if i < camadas {
                extra += perfil as usize * 88 + nivel as usize * 8;
            }
        }
        b.p += extra;
    }
    b.ue()?;
    let cor = b.ue()? as u8;
    if cor == 3 {
        b.um()?;
    }
    let (mut largura, mut altura) = (b.ue()?, b.ue()?);
    if b.um()? == 1 {
        let x = if matches!(cor, 1 | 2) { 2 } else { 1 };
        let y = if cor == 1 { 2 } else { 1 };
        largura = largura.checked_sub(b.ue()?.checked_add(b.ue()?)?.checked_mul(x)?)?;
        altura = altura.checked_sub(b.ue()?.checked_add(b.ue()?)?.checked_mul(y)?)?;
    }
    Some(Medida {
        largura,
        altura,
        cor: (cor, b.ue()? as u8, b.ue()? as u8),
    })
}

/// O decodificador passa de um para o outro sem recomeçar.
pub fn mesma_imagem(codec: Codec, a: &[u8], b: &[u8]) -> bool {
    a == b || medida(codec, a) == medida(codec, b)
}

/// Os cabeçalhos no formato que o MKV pede: `avcC`, `hvcC` ou a sequência do MPEG-2.
pub fn privado(codec: Codec, config: &[u8]) -> Option<Vec<u8>> {
    let por_tipo = |t: u8| -> Vec<&[u8]> {
        let mut v = unidades(config);
        v.retain(|u| tipo(codec, u) == t);
        v.dedup();
        v
    };
    let lista = |v: &mut Vec<u8>, us: &[&[u8]]| {
        for u in us {
            v.extend((u.len() as u16).to_be_bytes());
            v.extend(*u);
        }
    };
    match codec {
        Codec::H264 => {
            let (sps, pps) = (por_tipo(7), por_tipo(8));
            let s = sps.first()?.get(1..4)?;
            pps.first()?;
            let mut v = vec![1, s[0], s[1], s[2], 0xFF, 0xE0 | sps.len().min(31) as u8];
            lista(&mut v, &sps[..sps.len().min(31)]);
            v.push(pps.len().min(255) as u8);
            lista(&mut v, &pps[..pps.len().min(255)]);
            if ![66, 77, 88].contains(&s[0]) {
                let m = medida(codec, config)?;
                v.extend([0xFC | m.cor.0, 0xF8 | m.cor.1, 0xF8 | m.cor.2, 0]);
            }
            Some(v)
        }
        Codec::Hevc => {
            let grupos = [32, 33, 34].map(|t| (t, por_tipo(t)));
            if grupos.iter().any(|g| g.1.is_empty()) {
                return None;
            }
            let sps = sem_enchimento(grupos[1].1[0]);
            let m = medida(codec, config)?;
            let mut v = vec![1];
            v.extend(sps.get(3..15)?);
            v.extend([0xF0, 0, 0xFC, 0xFC | m.cor.0, 0xF8 | m.cor.1, 0xF8 | m.cor.2, 0, 0]);
            v.push(((sps[2] >> 1 & 7) + 1) << 3 | (sps[2] & 1) << 2 | 3);
            v.push(3);
            for (t, us) in &grupos {
                v.push(0x80 | t);
                v.extend((us.len() as u16).to_be_bytes());
                lista(&mut v, us);
            }
            Some(v)
        }
        Codec::Mpeg2 => Some(config.to_vec()),
        _ => None,
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn cabecalhos_de_audio() {
        // AAC-LC, 44,1 kHz, estéreo, 371 bytes.
        let q = adts(&[0xFF, 0xF1, 0x50, 0x80, 0x2E, 0x7F, 0xFC]).unwrap();
        assert_eq!((q.tamanho, q.taxa, q.canais, q.config), (371, 44100, 2, [0x12, 0x10]));
        assert_eq!(config_aac(&q.config), Some((44100, 2)));
        // MP3 128 kbps, 44,1 kHz.
        let q = mp3(&[0xFF, 0xFB, 0x90, 0x00]).unwrap();
        assert_eq!((q.tamanho, q.taxa, q.canais, q.amostras), (417, 44100, 2, 1152));
        // AC-3 384 kbps, 48 kHz, 5.1.
        let q = ac3(&[0x0B, 0x77, 0, 0, 0x1C, 0x40, 0xE1, 0]).unwrap();
        assert_eq!((q.tamanho, q.taxa, q.canais), (1536, 48000, 6));
    }

    #[test]
    fn unidades_de_video() {
        let v = para_annexb(&[0, 0, 0, 2, 0x65, 9, 0, 0, 0, 1, 0x41], 4, &[]);
        assert_eq!(v, [0, 0, 0, 1, 0x65, 9, 0, 0, 0, 1, 0x41]);
        assert!(eh_chave(Codec::H264, &v));
        assert!(!eh_chave(Codec::H264, &[0, 0, 1, 9, 16, 0, 0, 1, 0x41, 5]));
        let (sps, n) = avcc(&[1, 0, 0, 0, 0xFF, 0xE1, 0, 2, 0x67, 1, 1, 0, 1, 0x68]).unwrap();
        assert_eq!((sps.as_slice(), n), (&[0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68][..], 4));
    }

    #[test]
    fn cabecalhos_de_video() {
        // SPS de um HEVC de 1920 por 1080, 8 bits.
        let hevc = [
            0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78,
            0xA0, 0x03, 0xC0, 0x80, 0x10, 0xE5, 0x96, 0x66, 0x69, 0x24, 0xCA, 0xE0, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10,
        ];
        let mut c = Vec::new();
        for u in [&[0x40, 0x01, 0x0C][..], &hevc[..], &[0x44, 0x01, 0xC1][..]] {
            c.extend(INICIO);
            c.extend(u);
        }
        let m = medida(Codec::Hevc, &c).unwrap();
        assert_eq!((m.largura, m.altura, m.cor), (1920, 1080, (1, 0, 0)));
        let p = privado(Codec::Hevc, &c).unwrap();
        assert_eq!((p[0], p[1], p[12]), (1, 1, 0x78));
        // Vai e volta igual.
        assert_eq!(hvcc(&p), Some((c.clone(), 4)));
        let mut quadro = c.clone();
        quadro.extend([0, 0, 1, 0x26, 0x01, 0xAF]);
        assert_eq!(cabecalhos(Codec::Hevc, &quadro), c);

        let mpeg = [
            0, 0, 1, 0xB3, 0x2D, 0x02, 0x40, 0x33, 0, 0, 1, 0xB5, 1, 0, 0, 1, 0xB8, 9,
        ];
        let c = cabecalhos(Codec::Mpeg2, &mpeg);
        assert_eq!(c.len(), 13);
        let m = medida(Codec::Mpeg2, &c).unwrap();
        assert_eq!((m.largura, m.altura), (720, 576));
        assert!(medida(Codec::H264, &[0, 0, 1, 0x67, 0x64]).is_none());
    }
}
