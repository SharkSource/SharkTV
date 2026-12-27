//! Vídeos, listas e legendas com bytes trocados: tudo isto vem da internet, e nada pode derrubar o app.

use super::*;
use crate::rede::Arquivo;

/// Cópias de `bom` com alguns bytes trocados e, às vezes, sem o fim. `VOLTAS` pede um teste maior.
pub(crate) fn estragar(bom: &[u8], quantas: usize) -> impl Iterator<Item = Vec<u8>> + '_ {
    let vezes: usize = std::env::var("VOLTAS").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let mut semente = 11u32;
    let mut sorte = move || {
        semente = semente.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (semente >> 8) as usize
    };
    (0..quantas * vezes).map(move |_| {
        let mut b = bom.to_vec();
        for _ in 0..1 + sorte() % 8 {
            let onde = sorte() % b.len();
            b[onde] = match sorte() % 4 {
                0 => 0,
                1 => 0xFF,
                _ => sorte() as u8,
            };
        }
        if sorte() % 4 == 0 {
            b.truncate(sorte() % b.len());
        }
        b
    })
}

fn tocar(d: &mut dyn Demux) {
    for (id, _) in d.legendas() {
        d.escolher_legenda(Some(id));
    }
    for volta in 0..2 {
        for _ in 0..200 {
            if !matches!(d.proximo(), Ok(Some(_))) {
                break;
            }
        }
        d.falas();
        _ = d.duracao();
        if d.buscar(volta * SEGUNDO).is_err() {
            break;
        }
    }
}

#[test]
fn mp4() {
    for b in estragar(include_bytes!("../../tests/dados/legenda.mp4"), 400) {
        mp4::Fragmentos::default().segmento(&b);
        if let Ok(mut m) = mp4::Mp4::abrir(Arquivo::da_memoria(&b)) {
            tocar(&mut m);
        }
    }
}

#[test]
fn mkv() {
    for b in estragar(include_bytes!("../../tests/dados/legenda.mkv"), 400) {
        if let Ok(mut m) = mkv::Mkv::abrir(Arquivo::da_memoria(&b)) {
            tocar(&mut m);
        }
    }
}

/// Um pacote de TS com o conteúdo dado, completado com enchimento.
fn pacote_ts(pid: u16, comeca: bool, corpo: &[u8]) -> Vec<u8> {
    let mut p = vec![0x47, (pid >> 8) as u8 | u8::from(comeca) << 6, pid as u8];
    let sobra = 184 - corpo.len();
    if sobra == 0 {
        p.push(0x10);
    } else {
        p.extend([0x30, sobra as u8 - 1]);
        p.resize(4 + sobra, 0xFF);
        if sobra > 1 {
            p[5] = 0;
        }
    }
    p.extend(corpo);
    p
}

#[test]
fn ts() {
    let secao = |tabela: u8, corpo: &[u8]| {
        let mut s = vec![0, tabela, 0xB0, corpo.len() as u8 + 9, 0, 1, 0xC1, 0, 0];
        s.extend(corpo);
        s.extend([0; 4]);
        s
    };
    let mut b = pacote_ts(0, true, &secao(0, &[0, 1, 0xE1, 0]));
    let fluxos = [
        0xE1, 1, 0xF0, 0, 0x1B, 0xE1, 1, 0xF0, 0, 0x81, 0xE1, 2, 0xF0, 6, 0x0A, 4, b'p', b'o', b'r', 0,
    ];
    b.extend(pacote_ts(0x100, true, &secao(2, &fluxos)));
    let pes = |tipo: u8, dados: &[u8]| {
        let mut p = vec![0, 0, 1, tipo, 0, 0, 0x80, 0x80, 5, 0x21, 0, 0x01, 0, 0x01];
        p.extend(dados);
        p
    };
    let som = pes(0xBD, &include_bytes!("../../tests/dados/tom.ac3")[..4096]);
    let video = pes(0xE0, &[&[0, 0, 0, 1, 0x65, 0x88][..], &[7; 900]].concat());
    for (pid, p) in [(0x101, &video), (0x102, &som), (0x101, &video), (0x102, &som)] {
        for (i, c) in p.chunks(184).enumerate() {
            b.extend(pacote_ts(pid, i == 0, c));
        }
    }
    let ler = |b: &[u8]| {
        let (mut t, mut tempo) = (ts::Ts::default(), Continuo::default());
        for c in b.chunks(1000) {
            t.receber(c, &mut tempo);
        }
        t.terminar(&mut tempo);
        t.saida.len()
    };
    // Um quadro de imagem e quatro de som em cada PES.
    assert_eq!(ler(&b), 10);
    for b in estragar(&b, 400) {
        ler(&b);
    }
}

#[test]
fn cabecalhos_e_som() {
    const SPS: &[u8] = &[
        0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1E, 0xAC, 0xD9, 0x40, 0xA0, 0x2F, 0xF9, 0x70, 0x11, 0x00, 0x00, 0x03, 0x00,
        0x01, 0x00, 0x00, 0x03, 0x00, 0x32, 0x0F, 0x16, 0, 0, 0, 1, 0x68, 0xEB, 0xE3, 0xCB, 0x22, 0xC0, 0, 0, 1, 0x65,
        1, 2, 3,
    ];
    const HEVC: &[u8] = &[
        0, 0, 0, 1, 0x40, 0x01, 0x0C, 0, 0, 0, 1, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0xA0, 0x03, 0xC0, 0x80, 0x10, 0xE5, 0x96, 0x66, 0x69, 0x24, 0xCA,
        0xE0, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0, 0, 0, 1, 0x44, 0x01, 0xC1, 0, 0, 1, 0x26, 0x01, 0xAF,
    ];
    const MPEG: &[u8] = &[
        0, 0, 1, 0xB3, 0x2D, 0x02, 0x40, 0x33, 0, 0, 1, 0xB5, 1, 0, 0, 1, 0xB8, 9,
    ];
    for (codec, bom) in [
        (Codec::H264, SPS),
        (Codec::Hevc, HEVC),
        (Codec::Mpeg2, MPEG),
        (Codec::Av1, SPS),
        (Codec::Vp9, SPS),
    ] {
        for b in estragar(bom, 2000) {
            quadros::eh_chave(codec, &b);
            let c = quadros::cabecalhos(codec, &b);
            for c in [&b, &c] {
                _ = quadros::medida(codec, c);
                if let Some(p) = quadros::privado(codec, c) {
                    _ = (quadros::avcc(&p), quadros::hvcc(&p));
                }
            }
            _ = (quadros::avcc(&b), quadros::hvcc(&b), quadros::config_aac(&b));
            quadros::mesma_imagem(codec, bom, &b);
            for n in 1..=4 {
                quadros::para_annexb(&b, n, &[]);
            }
        }
    }
    for bom in [
        &include_bytes!("../../tests/dados/tom.ac3")[..],
        include_bytes!("../../tests/dados/tom.eac3"),
        &[0xFF, 0xF1, 0x4C, 0x80, 0x02, 0x1F, 0xFC, 1, 2, 3, 4, 5, 6, 7, 8, 9].repeat(4),
        &[&[0xFF, 0xFB, 0x90, 0x00][..], &[0; 413]].concat().repeat(3),
        &[
            b"ID3\x04\0\0\0\0\0\x3fPRIV\0\0\0\x35\0\0com.apple.streaming.transportStreamTimestamp\0"[..].to_vec(),
            vec![9; 40],
        ]
        .concat(),
    ] {
        for b in estragar(bom, 200) {
            _ = es::detectar(&b);
            _ = es::segmento(&b);
        }
    }
}

#[test]
fn textos() {
    let lista = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Português, BR\",URI=\"a/p.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=1280x720,AUDIO=\"a\"\nv/720.m3u8\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=0x01\n#EXT-X-MAP:URI=\"i\",BYTERANGE=\"9@0\"\n#EXTINF:5.5,ção\n#EXT-X-BYTERANGE:100@0\n../s.ts?u=é\n";
    for b in estragar(lista.as_bytes(), 1000) {
        hls::conferir(&String::from_utf8_lossy(&b));
    }
    let falas = "WEBVTT\n\nX-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:900000\n\n1\n00:00:01.000 --> 00:00:02.500 line:90%\n<i>Olá & bom</i> dia\n\n01:02:03,004 --> 01:02:05,006\n{\\an8}ação &amp; reação\n";
    for b in estragar(falas.as_bytes(), 1000) {
        let t = String::from_utf8_lossy(&b);
        legenda::do_vtt(&t, SEGUNDO, SEGUNDO);
        ler_falas(&t);
        legenda::do_mp4(&b);
        legenda::do_mkv(&b, true);
        legenda::do_mkv(&b, false);
    }
}
