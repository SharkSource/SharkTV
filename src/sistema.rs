//! Pedidos diretos ao Windows: ícone, tela cheia, escolha de arquivo e hora local.

use std::cell::Cell;
use std::ffi::c_void;
use std::path::PathBuf;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DefSubclassProc, FileOpenDialog, FileSaveDialog, IFileDialog, RemoveWindowSubclass, SIGDN_FILESYSPATH,
    SetWindowSubclass, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// O mesmo número usado no `build.rs`.
const ICONE: usize = 1;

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
}

const VIGIA: usize = 1;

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
        let (nome, tipos) = if qual == Arquivo::Lista {
            (w!("Listas M3U"), w!("*.m3u;*.m3u8;*.txt"))
        } else {
            (w!("Cópia do SharkTV"), w!("*.json"))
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
