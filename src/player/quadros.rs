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
}
