# Instala, abre e desinstala o SharkTV de verdade, conferindo cada etapa.
#
# Feito para uma máquina descartável: no fim, o programa fica desinstalado.

param([Parameter(Mandatory)] [string] $Pacotes)

$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'Este teste desinstala o SharkTV. Para rodá-lo mesmo assim, defina CI=true.' }

$app = "$env:LOCALAPPDATA\Programs\SharkTV"
$dados = "$env:APPDATA\SharkTV"
$executavel = "$app\SharkTV.exe"
$programas = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs"
$atalho = "$programas\SharkApps\SharkTV.lnk"
$solto = "$programas\SharkTV.lnk" # onde ficava até a 0.2.3
$silencioso = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'

function Conferir([string] $oque, $resultado) {
    if (-not $resultado) { throw "FALHOU: $oque" }
    Write-Host "ok: $oque"
}

function Esperar([int] $segundos, [scriptblock] $condicao) {
    $relogio = [Diagnostics.Stopwatch]::StartNew()
    while ($relogio.Elapsed.TotalSeconds -lt $segundos) {
        if (& $condicao) { return $true }
        Start-Sleep -Milliseconds 100
    }
    $false
}

$instalador = (Get-Item "$Pacotes\sharktv-*-instalador.exe").FullName
$zip = (Get-Item "$Pacotes\sharktv-*-x64.zip").FullName
$temporaria = Join-Path ([IO.Path]::GetTempPath()) "sharktv-teste-$PID"
Expand-Archive $zip $temporaria

New-Item -ItemType File -Force $solto | Out-Null
$registro = "$temporaria\instalacao.log"
$processo = Start-Process $instalador -ArgumentList ($silencioso + "/LOG=`"$registro`"") -PassThru -Wait
if ($processo.ExitCode) { Get-Content $registro | Select-Object -Last 40 }
Conferir "instalação terminou com código $($processo.ExitCode)" ($processo.ExitCode -eq 0)
Conferir 'o executável é o de 64 bits do pacote' ((Get-FileHash $executavel).Hash -eq (Get-FileHash "$temporaria\SharkTV.exe").Hash)
Conferir 'licenças instaladas' ((Test-Path "$app\LICENSE.md") -and (Test-Path "$app\LICENCAS-DE-TERCEIROS.txt"))
Conferir 'atalho no Menu Iniciar, na pasta SharkApps' (Test-Path $atalho)
Conferir 'o atalho antigo saiu' (-not (Test-Path $solto))
Conferir 'o Windows App Runtime foi junto' (Test-Path "$app\Microsoft.ui.xaml.dll")

# A janela só aparece se o executável encontrar o runtime que foi junto.
$env:SHARKTV_DADOS = "$temporaria\dados"
$janela = Start-Process $executavel -PassThru
$env:SHARKTV_DADOS = $null
$apareceu = Esperar 60 { $janela.Refresh(); $janela.HasExited -or $janela.MainWindowHandle -ne 0 }
Conferir 'a janela abriu' ($apareceu -and -not $janela.HasExited)

# O que a atualização pelo app faz: instala por cima com ele aberto e o abre de novo.
# Sem -Wait, que esperaria também o app reaberto, e ele não fecha.
$processo = Start-Process $instalador -ArgumentList '/SILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/ABRIR=1' -PassThru
$null = $processo.Handle # sem isto, o código de saída se perde
Conferir 'a atualização terminou' ($processo.WaitForExit(180000))
Conferir "atualização terminou com código $($processo.ExitCode)" ($processo.ExitCode -eq 0)
Conferir 'a versão antiga foi fechada' (Esperar 10 { $janela.HasExited })
$aberto = { Get-Process SharkTV -ErrorAction SilentlyContinue | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1 }
Conferir 'o app abriu de novo sozinho' (Esperar 60 { & $aberto })
$janela = & $aberto

# A que entra sozinha com o app escondido volta escondida.
$processo = Start-Process $instalador -ArgumentList ($silencioso + '/ABRIR=bandeja') -PassThru
$null = $processo.Handle
Conferir 'a atualização sozinha terminou' ($processo.WaitForExit(180000))
Conferir "atualização sozinha terminou com código $($processo.ExitCode)" ($processo.ExitCode -eq 0)
Conferir 'o app voltou' (Esperar 30 { Get-Process SharkTV -ErrorAction SilentlyContinue })
Start-Sleep -Seconds 8
Conferir 'e ficou perto do relógio, sem janela' ((Get-Process SharkTV -ErrorAction SilentlyContinue) -and -not (& $aberto))
Conferir 'o aviso da troca saiu' (-not (Test-Path "$dados\atualizacao\instalando"))
$janela = Get-Process SharkTV | Select-Object -First 1

# Continua aberta de propósito: o desinstalador precisa fechá-la.
$criada = -not (Test-Path $dados)
New-Item -ItemType Directory -Force $dados | Out-Null
# O que a atualização baixou não conta: sai junto com o programa.
$contar = { @(Get-ChildItem $dados -Recurse -File | Where-Object FullName -NotLike "$dados\atualizacao\*").Count }
$antes = & $contar
$processo = Start-Process "$app\unins000.exe" -ArgumentList $silencioso -PassThru -Wait
Conferir "desinstalação terminou com código $($processo.ExitCode)" ($processo.ExitCode -eq 0)
Conferir 'o programa foi fechado e removido' (Esperar 30 { $janela.HasExited -and -not (Test-Path $app) })
Conferir 'atalho e pasta removidos' (Esperar 10 { -not (Test-Path (Split-Path $atalho)) })
Conferir 'os dados ficaram' ((Test-Path $dados) -and (& $contar) -ge $antes)
Conferir 'o instalador baixado saiu' (-not (Test-Path "$dados\atualizacao"))

if ($criada) { Remove-Item $dados -Recurse -Force }
Remove-Item $temporaria -Recurse -Force
Write-Host 'instalador aprovado'
