//! Pedidos diretos ao Windows: ícone, tela cheia, escolha de arquivo e hora local.

use std::cell::Cell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DefSubclassProc, FOLDERID_Videos, FileOpenDialog, FileSaveDialog, IFileDialog, KF_FLAG_DEFAULT,
    RemoveWindowSubclass, SHGetKnownFolderPath, SIGDN_FILESYSPATH, SetWindowSubclass, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// O mesmo número usado no `build.rs`.
pub const ICONE: usize = 1;

pub fn por_icone(janela: *mut c_void) {
    let h = HWND(janela);
    // SAFETY: a janela existe durante a chamada; o número no lugar do nome é previsto por LoadImageW.
    unsafe {
        let modulo = GetModuleHandleW(None).unwrap_or_default();
        for (tipo, l, a) in [(ICON_SMALL, SM_CXSMICON, SM_CYSMICON), (ICON_BIG, SM_CXICON, SM_CYICON)] {
            if let Ok(i) = LoadImageW(
                Some(modulo.into()),
                PCWSTR(ICONE as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(l),
                GetSystemMetrics(a),
                LR_DEFAULTCOLOR,
            ) {
                SendMessageW(h, WM_SETICON, Some(WPARAM(tipo as usize)), Some(LPARAM(i.0 as isize)));
            }
        }
    }
}

thread_local! {
    static ANTES: Cell<Option<(isize, WINDOWPLACEMENT)>> = const { Cell::new(None) };
    /// O ponteiro e o canto da janelinha quando ela começou a ser arrastada.
    static PEGOU: Cell<Option<(POINT, RECT)>> = const { Cell::new(None) };
    /// Onde a janelinha estava da última vez.
    static JANELINHA: Cell<Option<RECT>> = const { Cell::new(None) };
}

const VIGIA: usize = 1;
const VIGIA_MENOR: usize = 2;
/// Temporizador que move a janelinha com o mouse.
const ARRASTE: usize = 0x5ACC;
/// Janelinha, em pontos.
const MENOR: (i32, i32) = (480, 270);
const MINIMA: (i32, i32) = (256, 144);

/// Em tela cheia, fica acima da barra de tarefas só enquanto a janela está em uso: quem troca
/// de programa não fica com o vídeo na frente.
unsafe extern "system" fn vigiar(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    // SAFETY: chamada pelo Windows na thread da janela, com os argumentos da própria mensagem.
    unsafe {
        if m == WM_ACTIVATE {
            por_acima(h, w.0 & 0xffff != 0);
        }
        DefSubclassProc(h, m, w, l)
    }
}

fn por_acima(h: HWND, sim: bool) {
    let onde = if sim { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: só muda a ordem da janela do próprio app.
    unsafe {
        _ = SetWindowPos(h, Some(onde), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Na janelinha, vale um tamanho mínimo menor que o da janela normal.
unsafe extern "system" fn vigiar_menor(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    // SAFETY: chamada pelo Windows na thread da janela; nas duas mensagens tratadas, `l` aponta para a
    // estrutura de cada uma, que começa pelo retângulo em WM_NCCALCSIZE.
    unsafe {
        if m == WM_TIMER && w.0 == ARRASTE {
            arrastar(h);
            return LRESULT(0);
        }
        let topo = (m == WM_NCCALCSIZE && l.0 != 0).then(|| (*(l.0 as *const RECT)).top);
        let r = DefSubclassProc(h, m, w, l);
        if let Some(t) = topo {
            // Sem título, sobraria uma faixa clara em cima.
            (*(l.0 as *mut RECT)).top = t;
        }
        if m == WM_GETMINMAXINFO && l.0 != 0 {
            let i = &mut *(l.0 as *mut MINMAXINFO);
            i.ptMinTrackSize = POINT {
                x: em_pixels(h, MINIMA.0),
                y: em_pixels(h, MINIMA.1),
            };
        }
        r
    }
}

fn em_pixels(h: HWND, pontos: i32) -> i32 {
    // SAFETY: só consulta a janela do próprio app.
    pontos * unsafe { GetDpiForWindow(h) }.max(96) as i32 / 96
}

/// Vídeo em uma janela pequena, sem moldura e sempre por cima das outras. Só na thread da janela e
/// fora da tela cheia.
pub fn janelinha(janela: isize, sim: bool) {
    let h = HWND(janela as *mut c_void);
    // SAFETY: a janela é a do próprio app e as estruturas vivem durante as chamadas.
    unsafe {
        match (sim, ANTES.take()) {
            (true, None) => {
                let estilo = GetWindowLongPtrW(h, GWL_STYLE);
                let mut p = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                let mut m = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                _ = GetWindowPlacement(h, &mut p);
                if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() {
                    return;
                }
                ANTES.set(Some((estilo, p)));
                _ = SetWindowSubclass(h, Some(vigiar_menor), VIGIA_MENOR, 0);
                if estilo & WS_MAXIMIZE.0 as isize != 0 {
                    _ = ShowWindow(h, SW_RESTORE);
                }
                // A borda de redimensionar fica; o título sai.
                let sem = (WS_CAPTION | WS_MAXIMIZE | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX).0 as isize;
                SetWindowLongPtrW(h, GWL_STYLE, estilo & !sem | WS_THICKFRAME.0 as isize);
                let (l, a) = (em_pixels(h, MENOR.0), em_pixels(h, MENOR.1));
                let folga = em_pixels(h, 16);
                let canto = RECT {
                    left: m.rcWork.right - l - folga,
                    top: m.rcWork.bottom - a - folga,
                    right: m.rcWork.right - folga,
                    bottom: m.rcWork.bottom - folga,
                };
                // Volta para onde o usuário a deixou, se aquela tela ainda existe.
                let r = JANELINHA
                    .get()
                    .filter(|r| !MonitorFromRect(r, MONITOR_DEFAULTTONULL).is_invalid())
                    .unwrap_or(canto);
                _ = SetWindowPos(
                    h,
                    Some(HWND_TOPMOST),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_FRAMECHANGED,
                );
            }
            (false, Some((estilo, p))) => {
                let mut r = RECT::default();
                if GetWindowRect(h, &mut r).is_ok() {
                    JANELINHA.set(Some(r));
                }
                _ = RemoveWindowSubclass(h, Some(vigiar_menor), VIGIA_MENOR);
                PEGOU.set(None);
                por_acima(h, false);
                SetWindowLongPtrW(h, GWL_STYLE, estilo);
                _ = SetWindowPlacement(h, &p);
                _ = SetWindowPos(
                    h,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                );
            }
            (_, antes) => ANTES.set(antes),
        }
    }
}

/// O botão do mouse desceu sobre a janelinha: ela segue o ponteiro até ele soltar.
pub fn pegar(janela: isize) {
    let h = HWND(janela as *mut c_void);
    let (mut p, mut r) = (POINT::default(), RECT::default());
    // SAFETY: as estruturas vivem durante as chamadas, e a janela é a do próprio app.
    unsafe {
        if GetCursorPos(&mut p).is_ok() && GetWindowRect(h, &mut r).is_ok() {
            PEGOU.set(Some((p, r)));
            SetTimer(Some(h), ARRASTE, 10, None);
        }
    }
}

fn arrastar(h: HWND) {
    let mut p = POINT::default();
    // SAFETY: só consulta o mouse e muda a posição da janela do próprio app.
    unsafe {
        // Para canhotos, o botão principal pode ser o direito.
        let apertado = [VK_LBUTTON, VK_RBUTTON]
            .iter()
            .any(|b| GetAsyncKeyState(i32::from(b.0)) < 0)
            && GetCursorPos(&mut p).is_ok();
        let Some((de, r)) = PEGOU.get().filter(|_| apertado) else {
            PEGOU.set(None);
            _ = KillTimer(Some(h), ARRASTE);
            return;
        };
        // Um clique parado ou um pouco tremido não move.
        if (p.x - de.x).abs() + (p.y - de.y).abs() < 4 {
            return;
        }
        _ = SetWindowPos(
            h,
            None,
            r.left + p.x - de.x,
            r.top + p.y - de.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Traz a janela para a frente, como depois de um clique no aviso.
pub fn trazer(janela: isize) {
    let h = HWND(janela as *mut c_void);
    // SAFETY: a janela é a do próprio app.
    unsafe {
        if IsIconic(h).as_bool() {
            _ = ShowWindow(h, SW_RESTORE);
        }
        _ = SetForegroundWindow(h);
    }
}

/// Ninguém mexe no computador há um minuto.
pub fn parado() -> bool {
    let mut ultimo = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: a estrutura é local e leva o próprio tamanho.
    unsafe { GetLastInputInfo(&mut ultimo).as_bool() && GetTickCount().wrapping_sub(ultimo.dwTime) > 60_000 }
}

/// Se o usuário pode estar vendo a janela.
pub fn a_vista(janela: isize) -> bool {
    let h = HWND(janela as *mut c_void);
    // SAFETY: só consulta a janela do próprio app.
    unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
}

/// Pisca o botão na barra de tarefas até o usuário abrir a janela.
pub fn piscar(janela: isize) {
    let f = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd: HWND(janela as _),
        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
        ..Default::default()
    };
    // SAFETY: a estrutura vive durante a chamada.
    unsafe { _ = FlashWindowEx(&f) };
}

/// Só na thread da janela. Guarda a posição para voltar igual.
pub fn tela_cheia(janela: isize, sim: bool) {
    let h = HWND(janela as *mut c_void);
    // SAFETY: a janela é a do próprio app e as estruturas vivem durante as chamadas.
    unsafe {
        match (sim, ANTES.take()) {
            (true, None) => {
                let estilo = GetWindowLongPtrW(h, GWL_STYLE);
                let mut p = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                let mut m = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                _ = GetWindowPlacement(h, &mut p);
                if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() {
                    return;
                }
                ANTES.set(Some((estilo, p)));
                SetWindowLongPtrW(h, GWL_STYLE, estilo & !((WS_OVERLAPPEDWINDOW | WS_MAXIMIZE).0 as isize));
                let RECT {
                    left,
                    top,
                    right,
                    bottom,
                } = m.rcMonitor;
                _ = SetWindowPos(
                    h,
                    Some(HWND_TOP),
                    left,
                    top,
                    right - left,
                    bottom - top,
                    SWP_FRAMECHANGED,
                );
                _ = SetWindowSubclass(h, Some(vigiar), VIGIA, 0);
                por_acima(h, true);
            }
            (false, Some((estilo, p))) => {
                _ = RemoveWindowSubclass(h, Some(vigiar), VIGIA);
                por_acima(h, false);
                SetWindowLongPtrW(h, GWL_STYLE, estilo);
                _ = SetWindowPlacement(h, &p);
                _ = SetWindowPos(
                    h,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                );
            }
            (_, antes) => ANTES.set(antes),
        }
    }
}

/// O que a janela de arquivos abre ou grava.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Arquivo {
    Lista,
    AbrirCopia,
    GuardarCopia,
    Legenda,
}

/// Bloqueia até o usuário escolher; chame fora da thread da janela.
pub fn escolher_arquivo(janela: isize, qual: Arquivo) -> Option<PathBuf> {
    // SAFETY: a thread é própria desta janela de escolha e inicia o COM antes de usá-lo.
    unsafe {
        _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileDialog = if qual == Arquivo::GuardarCopia {
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?
        } else {
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?
        };
        let (nome, tipos) = match qual {
            Arquivo::Lista => (w!("Listas M3U"), w!("*.m3u;*.m3u8;*.txt")),
            Arquivo::Legenda => (w!("Legendas"), w!("*.srt;*.vtt;*.zip")),
            _ => (w!("Cópia do SharkTV"), w!("*.json")),
        };
        let todos = COMDLG_FILTERSPEC {
            pszName: w!("Todos os arquivos"),
            pszSpec: w!("*.*"),
        };
        let tipo = COMDLG_FILTERSPEC {
            pszName: nome,
            pszSpec: tipos,
        };
        if qual == Arquivo::GuardarCopia {
            d.SetFileTypes(&[tipo]).ok()?;
            d.SetDefaultExtension(w!("json")).ok()?;
            d.SetFileName(w!("SharkTV.json")).ok()?;
        } else {
            d.SetFileTypes(&[tipo, todos]).ok()?;
        }
        d.Show(Some(HWND(janela as *mut c_void))).ok()?;
        let nome = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let caminho = nome.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(nome.0 as _));
        caminho
    }
}

/// Abre um endereço no navegador padrão.
pub fn abrir_pagina(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    // SAFETY: os textos vivem durante a chamada e o endereço é sempre https.
    unsafe {
        _ = ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

/// Onde ficam as gravações: `Vídeos\SharkTV`.
pub fn pasta_de_gravacoes() -> PathBuf {
    // `SHARKTV_DADOS` também separa as gravações, para testar sem tocar nas reais.
    if std::env::var_os("SHARKTV_DADOS").is_some() {
        return nucleo::dados::pasta().join("gravacoes");
    }
    // SAFETY: o Windows aloca o texto, copiado antes de ser liberado.
    let videos = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).map(|t| {
            let c = t.to_string();
            CoTaskMemFree(Some(t.0 as _));
            c
        })
    };
    let videos = videos.ok().and_then(Result::ok).map(PathBuf::from);
    videos.unwrap_or_else(nucleo::dados::pasta).join("SharkTV")
}

/// Mostra a pasta no Explorador.
pub fn abrir_pasta(pasta: &Path) {
    if !pasta.is_dir() {
        return;
    }
    // SAFETY: os textos vivem durante a chamada; "explore" só abre pastas.
    unsafe {
        _ = ShellExecuteW(
            None,
            w!("explore"),
            &HSTRING::from(pasta.as_os_str()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// O ícone em um arquivo, como o Windows pede para os avisos.
pub fn icone_em_arquivo() -> Option<PathBuf> {
    let c = nucleo::dados::pasta().join("sharktv.png");
    let atual = include_bytes!("../assets/sharktv.png");
    // Compara o conteúdo porque a cópia pode ser de uma versão com outro ícone.
    if std::fs::read(&c).ok().as_deref() != Some(atual.as_slice()) {
        std::fs::write(&c, atual).ok()?;
    }
    Some(c)
}

/// Segundos desde 1970.
pub fn agora() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Segundos a somar ao UTC para o horário do computador.
pub fn fuso() -> i64 {
    let mut z = TIME_ZONE_INFORMATION::default();
    // SAFETY: a estrutura vive durante a chamada.
    let estacao = unsafe { GetTimeZoneInformation(&mut z) };
    let extra = if estacao == 2 { z.DaylightBias } else { z.StandardBias };
    -i64::from(z.Bias + extra) * 60
}

/// `13:05` no horário do computador.
pub fn hora(momento: i64) -> String {
    let s = (momento + fuso()).rem_euclid(86400);
    format!("{:02}:{:02}", s / 3600, s / 60 % 60)
}

/// Dia no horário do computador, contado desde 1970.
pub fn dia(momento: i64) -> i64 {
    (momento + fuso()).div_euclid(86400)
}
