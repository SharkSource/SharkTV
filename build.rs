//! Embute `assets/sharktv.ico` no executável. O arquivo .res é montado aqui, para não
//! depender do `rc.exe` nem de outro crate. Ao empacotar (`SHARKTV_PACOTE`), põe também o
//! Windows App Runtime ao lado do executável, para ele não precisar estar instalado.

use std::{env, fs, path::Path};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// O mesmo número usado em `src/sistema.rs`.
const ICON_ID: u16 = 1;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/sharktv.ico");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    println!("cargo:rerun-if-env-changed=SHARKTV_PACOTE");
    if env::var_os("SHARKTV_PACOTE").is_some() {
        windows_reactor_setup::as_self_contained();
    }
    // O windows-reactor usa esta biblioteca, que só existe no Windows 11, para achar o App Runtime
    // instalado. Carregada só na hora do uso, ela não impede o app empacotado de abrir no 10.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:api-ms-win-appmodel-runtime-l1-1-5.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    let icon = fs::read("assets/sharktv.ico").expect("assets/sharktv.ico");
    let file = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("sharktv.res");
    fs::write(&file, resources(&icon)).expect("sharktv.res");
    println!("cargo:rustc-link-arg-bins={}", file.display());
}

/// No .ico, cada imagem é descrita por 16 bytes que terminam com a posição dela no
/// arquivo. No executável são 14 bytes, que terminam com o número do recurso.
fn resources(icon: &[u8]) -> Vec<u8> {
    let number = |at: usize| u32::from_le_bytes(icon[at..at + 4].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes([icon[4], icon[5]]);
    let mut group = icon[..6].to_vec();
    let mut file = Vec::new();
    push(&mut file, 0, 0, &[]); // Todo .res começa com um recurso vazio.
    for index in 0..count {
        let entry = 6 + 16 * usize::from(index);
        let (size, start) = (number(entry + 8), number(entry + 12));
        push(&mut file, RT_ICON, index + 1, &icon[start..start + size]);
        group.extend(&icon[entry..entry + 12]);
        group.extend((index + 1).to_le_bytes());
    }
    push(&mut file, RT_GROUP_ICON, ICON_ID, &group);
    file
}

fn push(file: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    const HEADER: u32 = 32;
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(HEADER.to_le_bytes());
    for number in [0xFFFF, kind, 0xFFFF, id] {
        file.extend(number.to_le_bytes());
    }
    file.extend([0; 16]); // Versão, idioma e características: não usados.
    file.extend(data);
    file.resize(file.len().next_multiple_of(4), 0);
}
