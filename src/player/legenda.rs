//! Legendas em texto de dentro do vídeo: SRT e ASS (MKV), tx3g (MP4) e WebVTT (HLS).

use super::{SEGUNDO, Tempo};
use std::io::Read;

/// Um texto e o tempo em que ele aparece.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fala {
    pub inicio: Tempo,
    pub fim: Tempo,
    pub texto: String,
}

/// Tira marcas como `<i>` e `{\an8}` e resolve os códigos de letras mais usados.
pub fn limpar(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    let mut resto = t;
    while let Some(i) = resto.find(['<', '{', '&', '\\', '\r']) {
        s.push_str(&resto[..i]);
        resto = &resto[i..];
        let fecha = |f: char| resto.find(f).map(|p| p + 1);
        let n = match resto.as_bytes()[0] {
            // Um "<" solto, como em "a < b", fica.
            b'<' if resto[1..].starts_with(|c: char| c == '/' || c.is_ascii_alphabetic() || c.is_ascii_digit()) => {
                fecha('>')
            }
            b'{' if resto[1..].starts_with('\\') => fecha('}'),
            b'\r' => Some(1),
            b'\\' if resto[1..].starts_with(['N', 'n']) => {
                s.push('\n');
                Some(2)
            }
            b'\\' if resto[1..].starts_with('h') => {
                s.push(' ');
                Some(2)
            }
            b'&' => [
                ("&amp;", "&"),
                ("&lt;", "<"),
                ("&gt;", ">"),
                ("&nbsp;", " "),
                ("&quot;", "\""),
                ("&lrm;", ""),
                ("&rlm;", ""),
            ]
            .iter()
            .find(|c| resto.starts_with(c.0))
            .map(|c| {
                s.push_str(c.1);
                c.0.len()
            }),
            _ => None,
        };
        let n = n.unwrap_or_else(|| {
            s.push_str(&resto[..1]);
            1
        });
        resto = &resto[n..];
    }
    s.push_str(resto);
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Texto de um bloco do MKV.
pub fn do_mkv(dados: &[u8], ass: bool) -> String {
    let mut aberto = Vec::new();
    // Os textos costumam vir comprimidos, e o leitor de MKV entrega como estão.
    let inteiro = dados.first() == Some(&0x78)
        && flate2::read::ZlibDecoder::new(dados)
            .take(1 << 20)
            .read_to_end(&mut aberto)
            .is_ok();
    let t = String::from_utf8_lossy(if inteiro { &aberto } else { dados });
    if !ass {
        return limpar(&t);
    }
    // Ordem, camada, estilo, nome, três margens, efeito e o texto. Desenhos não são falas.
    let texto = t.splitn(9, ',').nth(8).unwrap_or("");
    if texto.contains("\\p1") {
        String::new()
    } else {
        limpar(texto)
    }
}

/// Texto de uma amostra tx3g: o tamanho em dois bytes, o texto e os estilos.
pub fn do_mp4(dados: &[u8]) -> String {
    let Some(n) = dados.get(..2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]]))) else {
        return String::new();
    };
    let t = dados.get(2..2 + n).unwrap_or(&[]);
    match t {
        [0xFE, 0xFF, r @ ..] => {
            let u: Vec<u16> = r.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            limpar(&String::from_utf16_lossy(&u))
        }
        _ => limpar(&String::from_utf8_lossy(t)),
    }
}

/// `01:02:03.450` ou `02:03.450`.
fn tempo(t: &str) -> Option<Tempo> {
    let mut s = 0.0;
    for p in t.trim().split(':') {
        s = s * 60.0 + p.replace(',', ".").parse::<f64>().ok()?;
    }
    Some((s * SEGUNDO as f64) as Tempo)
}

/// Falas de um arquivo WebVTT que começa em `inicio` na linha do tempo.
pub fn do_vtt(texto: &str, inicio: Tempo, dura: Tempo) -> Vec<Fala> {
    let mut v = Vec::new();
    let mut linhas = texto.lines();
    while let Some(l) = linhas.next() {
        let Some((de, ate)) = l.split_once("-->") else { continue };
        let (Some(de), Some(ate)) = (tempo(de), ate.split_whitespace().next().and_then(tempo)) else {
            continue;
        };
        let corpo: Vec<&str> = linhas.by_ref().take_while(|l| !l.trim().is_empty()).collect();
        // Uns servidores contam do começo do vídeo; outros, do começo de cada pedaço.
        let soma = if de + dura + SEGUNDO < inicio { inicio } else { 0 };
        let texto = limpar(&corpo.join("\n"));
        if !texto.is_empty() {
            v.push(Fala {
                inicio: de + soma,
                fim: ate + soma,
                texto,
            });
        }
    }
    v
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn marcas_somem() {
        assert_eq!(
            limpar("{\\an8}<i>Olá,</i>\r\n<font color=\"#fff\">você &amp; eu</font>"),
            "Olá,\nvocê & eu"
        );
        assert_eq!(limpar("a < b {nota}"), "a < b {nota}");
        assert_eq!(do_mkv(b"0,0,Default,,0,0,0,,{\\i1}Um,\\Ndois", true), "Um,\ndois");
        assert_eq!(do_mp4(b"\x00\x05Ol\xC3\xA1!\x00\x00styl"), "Olá!");
        assert_eq!(do_mp4(&[0, 0]), "");
    }

    #[test]
    fn texto_comprimido() {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all("Boa noite".as_bytes()).unwrap();
        assert_eq!(do_mkv(&z.finish().unwrap(), false), "Boa noite");
        assert_eq!(do_mkv(b"xadrez", false), "xadrez");
    }

    #[test]
    fn webvtt() {
        let t = "WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n\n1\n00:01.000 --> 00:02.500 line:80%\n<v Ana>Oi\ntudo bem?\n\n01:00:00.000 --> 01:00:01.000\nFim\n";
        let v = do_vtt(t, 0, 6 * SEGUNDO);
        assert_eq!(v.len(), 2);
        assert_eq!(
            (v[0].inicio, v[0].fim, v[0].texto.as_str()),
            (SEGUNDO, SEGUNDO * 5 / 2, "Oi\ntudo bem?")
        );
        // Contado do começo do pedaço.
        assert_eq!(do_vtt(t, 60 * SEGUNDO, 6 * SEGUNDO)[0].inicio, 61 * SEGUNDO);
        assert_eq!(do_vtt(t, 60 * SEGUNDO, 6 * SEGUNDO)[1].inicio, 3600 * SEGUNDO);
    }
}
