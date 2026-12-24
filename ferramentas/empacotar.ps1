# Gera os arquivos de uma versão em target\pacotes: zip de 64 bits, instalador e somas.
#
# O instalador exige o Inno Setup 6. Sem ele, só o zip é gerado.

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Split-Path $PSScriptRoot)

$versao = (cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json).packages[0].version
$saida = Join-Path $PWD 'target\pacotes'
if (Test-Path $saida) { Remove-Item $saida -Recurse -Force }
$pasta = Join-Path $saida 'x64'
New-Item -ItemType Directory $pasta | Out-Null

# O Rust embute nos executáveis os caminhos de quem compila, inclusive o nome do usuário. Um arquivo
# de configuração se soma às opções do projeto; a variável RUSTFLAGS as substituiria.
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$trocas = [ordered]@{ $cargo = 'cargo'; "$PWD" = 'sharktv'; (rustc --print sysroot) = 'rust' }
$opcoes = $trocas.GetEnumerator() | ForEach-Object { "'--remap-path-prefix'"; "'$($_.Key)=$($_.Value)'" }
$config = Join-Path $saida 'caminhos.toml'
@"
[target.'cfg(all(windows, target_env = "msvc"))']
rustflags = [$($opcoes -join ', ')]
"@ | Set-Content $config

$alvo = 'x86_64-pc-windows-msvc'
$env:SHARKTV_PACOTE = '1'
try {
    cargo build --release --locked --bin SharkTV --target $alvo --target-dir target/publicar --config $config
} finally {
    $env:SHARKTV_PACOTE = $null
}

# O executável e o Windows App Runtime, com os textos só em português e inglês.
$pronto = "target\publicar\$alvo\release"
Copy-Item "$pronto\SharkTV.exe" $pasta
Copy-Item "$pronto\*" $pasta -Include '*.dll', '*.pri'
foreach ($p in 'Microsoft.UI.Xaml', 'pt-BR', 'pt-PT', 'en-us') { Copy-Item "$pronto\$p" $pasta -Recurse }

$texto = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("$pasta\SharkTV.exe"))
foreach ($proibido in ':\Users\', "$PWD\", 'pages.dev') {
    if ($texto.Contains($proibido, [StringComparison]::OrdinalIgnoreCase)) {
        throw "O executável contém '$proibido': um caminho da máquina que o compilou ou o endereço de uma lista."
    }
}

python ferramentas/licencas.py (Join-Path $pasta 'LICENCAS-DE-TERCEIROS.txt')
Copy-Item LICENSE.md $pasta
Compress-Archive "$pasta\*" (Join-Path $saida "sharktv-$versao-x64.zip")

$inno = (Get-Command iscc -ErrorAction SilentlyContinue).Source
if (-not $inno) {
    $inno = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" |
        Where-Object { Test-Path $_ } | Select-Object -First 1
}
if ($inno) {
    & $inno /Qp "/DVersao=$versao" "/DPacotes=$saida" instalador\sharktv.iss
} elseif ($env:CI) {
    throw 'O Inno Setup não foi encontrado.'
} else {
    Write-Warning 'O Inno Setup não foi encontrado; o instalador não foi gerado.'
}

Get-ChildItem $saida -File | Where-Object Name -like "sharktv-$versao*" | Sort-Object Name |
    ForEach-Object { "$((Get-FileHash $_).Hash.ToLower())  $($_.Name)" } |
    Set-Content (Join-Path $saida 'SHA256SUMS.txt')
Get-Content (Join-Path $saida 'SHA256SUMS.txt')
