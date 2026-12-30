//! Testa o player sem janela: `cargo run --release --example tocar -- URL [segundos] [busca] [foto.bmp]`
//!
//! `SAIDA` escolhe a saída de som por uma parte do nome.
//! `VELOCIDADE=1.5`, `LEGENDA=1` e `PREENCHER=1` ligam o que cada nome diz.

use nucleo::formato::Fonte;
use nucleo::player::{Pedido, Player, SEGUNDO, Tela, saidas};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

fn cpu() -> f64 {
    let mut t = [FILETIME::default(); 4];
    let [a, b, c, d] = &mut t;
    unsafe { _ = GetProcessTimes(GetCurrentProcess(), a, b, c, d) };
    let s = |f: &FILETIME| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) as f64 / 1e7;
    s(&t[2]) + s(&t[3])
}

fn memoria() -> f64 {
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    unsafe { _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut m, size_of_val(&m) as u32) };
    m.PagefileUsage as f64 / 1048576.0
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let url = a.first().expect("informe o endereço");
    let segundos: u64 = a.get(1).and_then(|v| v.parse().ok()).unwrap_or(10);
    let busca: i64 = a.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
    let tela = Arc::new(Tela::nova().expect("GPU sem suporte a vídeo"));
    tela.redimensionar((1920, 1080), (1.0, 1.0));
    let mut p = Player::novo(Some(Arc::clone(&tela)), || {});
    p.volume(0.0);
    if let Ok(nome) = std::env::var("SAIDA") {
        let s = saidas().into_iter().find(|s| s.nome.contains(&nome));
        p.saida(Some(s.expect("saída desconhecida").id));
    }
    let ligado = |n: &str| std::env::var_os(n).is_some();
    let velocidade: f64 = std::env::var("VELOCIDADE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1.0);
    p.velocidade(velocidade);
    p.com_legenda(ligado("LEGENDA"));
    p.preencher(ligado("PREENCHER"));
    let mut texto = String::new();
    let mut aviso = String::new();
    let inicio = Instant::now();
    p.tocar(Pedido {
        fontes: vec![Fonte::nova(url)],
        primeira: 0,
        inicio: 0,
        altura_maxima: 1080,
        canal: None,
    });
    let mut fase = p.estado().fase;
    let mut base = None;
    let mut buscou = busca == 0;
    while inicio.elapsed() < Duration::from_secs(segundos) {
        std::thread::sleep(Duration::from_millis(100));
        let e = p.estado();
        if e.fase != fase {
            fase = e.fase;
            println!(
                "{:6.2}s {:?} pos {:.2} {}",
                inicio.elapsed().as_secs_f32(),
                fase,
                e.posicao as f64 / 1e7,
                e.erro
            );
        }
        if e.aviso != aviso {
            aviso = e.aviso.clone();
            println!("{:6.2}s aviso {aviso:?}", inicio.elapsed().as_secs_f32());
        }
        if e.texto != texto {
            texto = e.texto.clone();
            println!(
                "{:6.2}s pos {:.2} legenda {texto:?}",
                inicio.elapsed().as_secs_f32(),
                e.posicao as f64 / 1e7
            );
        }
        if base.is_none() && e.quadros > 60 {
            base = Some((Instant::now(), cpu(), e.quadros, e.posicao));
        }
        if !buscou && inicio.elapsed() > Duration::from_secs(segundos / 2) {
            buscou = true;
            println!("{:6.2}s busca {busca}", inicio.elapsed().as_secs_f32());
            p.buscar(busca * SEGUNDO);
        }
    }
    let e = p.estado();
    println!(
        "pos {:.2} dur {:?} quadros {} perdidos {} audios {:?} atual {:?} aviso {:?}",
        e.posicao as f64 / 1e7,
        e.duracao.map(|d| d as f64 / 1e7),
        e.quadros,
        e.perdidos,
        e.audios.iter().map(|a| &a.nome).collect::<Vec<_>>(),
        e.audio,
        e.aviso
    );
    if let Some((t, c, q, pos)) = base {
        let s = t.elapsed().as_secs_f64();
        println!(
            "andou {:.3}x, imagem {:?}, legendas {:?}",
            (e.posicao - pos) as f64 / 1e7 / s,
            e.imagem,
            e.legendas.iter().map(|l| &l.nome).collect::<Vec<_>>()
        );
        println!(
            "{:.1} quadros/s, CPU {:.2}% de um núcleo, memória {:.0} MB",
            (e.quadros - q) as f64 / s,
            (cpu() - c) / s * 100.0,
            memoria()
        );
    }
    if let Some(f) = a.get(3) {
        p.pausar(true);
        std::thread::sleep(Duration::from_millis(100));
        let (l, h, px) = tela.foto().expect("foto");
        let mut b = b"BM".to_vec();
        b.extend((54 + px.len() as u32).to_le_bytes());
        b.extend([0; 4]);
        for v in [54u32, 40, l] {
            b.extend(v.to_le_bytes());
        }
        b.extend((-(h as i32)).to_le_bytes());
        b.extend([1, 0, 32, 0]);
        b.extend([0; 24]);
        b.extend(px);
        std::fs::write(f, b).unwrap();
    }
}
