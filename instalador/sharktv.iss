; Instalador do SharkTV (Inno Setup 6), gerado por ferramentas\empacotar.ps1.
;
; Instala só para o usuário atual, sem pedir administrador. O Windows App Runtime vai junto.

#ifndef Versao
  #error Defina a versão: /DVersao=1.2.3
#endif
#ifndef Pacotes
  #error Defina a pasta dos pacotes: /DPacotes=C:\...\target\pacotes
#endif

[Setup]
AppId={{B7E3C1A4-93F2-4E0B-8C57-5A1D6F0E92C8}
AppName=SharkTV
AppVersion={#Versao}
AppPublisher=SharkSource
AppPublisherURL=https://github.com/SharkSource/SharkTV
AppSupportURL=https://github.com/SharkSource/SharkTV/issues
VersionInfoVersion={#Versao}
DefaultDirName={localappdata}\Programs\SharkTV
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
MinVersion=10.0.17763
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
OutputDir={#Pacotes}
OutputBaseFilename=sharktv-{#Versao}-instalador
SetupIconFile=..\assets\sharktv.ico
UninstallDisplayIcon={app}\SharkTV.exe
UninstallDisplayName=SharkTV
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[Languages]
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[Tasks]
Name: "area"; Description: "Criar um atalho na área de trabalho"; Flags: unchecked

[InstallDelete]
; O Windows App Runtime da versão anterior pode ter outros arquivos.
Type: files; Name: "{app}\*.dll"
Type: files; Name: "{app}\*.pri"
; Até a 0.2.3, o atalho ficava fora da pasta SharkApps.
Type: files; Name: "{userprograms}\SharkTV.lnk"

[Files]
Source: "{#Pacotes}\x64\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{userprograms}\SharkApps\SharkTV"; Filename: "{app}\SharkTV.exe"
Name: "{userdesktop}\SharkTV"; Filename: "{app}\SharkTV.exe"; Tasks: area

[Registry]
; Nome e ícone dos avisos, criados pelo app; a desinstalação os leva.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\SharkSource.SharkTV"; Flags: dontcreatekey uninsdeletekey

; Fica quando ainda há outro app nela.
[UninstallDelete]
Type: dirifempty; Name: "{userprograms}\SharkApps"
; O instalador que a atualização baixou.
Type: filesandordirs; Name: "{userappdata}\SharkTV\atualizacao"

[Run]
Filename: "{app}\SharkTV.exe"; Description: "Abrir o SharkTV"; Flags: nowait postinstall skipifsilent
; Na atualização pelo próprio app, ele abre de novo sozinho.
Filename: "{app}\SharkTV.exe"; Parameters: "{code:OQueAbrir}"; Flags: nowait skipifnotsilent; Check: PediuParaAbrir

[Code]
{ O app aberto no meio da troca vê o aviso "instalando", deixa em "reabrir" o que era para abrir e sai;
  veja src\atualizacao.rs. }
function Atualizacao(Nome: String): String;
begin
  Result := ExpandConstant('{userappdata}\SharkTV\atualizacao\') + Nome;
end;

function PediuParaAbrir: Boolean;
begin
  DeleteFile(Atualizacao('instalando'));
  Result := (ExpandConstant('{param:ABRIR|0}') <> '0') or FileExists(Atualizacao('reabrir'));
end;

function OQueAbrir(Parametro: String): String;
var
  Texto: AnsiString;
begin
  Result := '';
  if ExpandConstant('{param:ABRIR|0}') = 'bandeja' then
    Result := '--bandeja'
  else if LoadStringFromFile(Atualizacao('reabrir'), Texto) then
    Result := UTF8Decode(Texto);
  DeleteFile(Atualizacao('reabrir'));
end;

procedure DeinitializeSetup;
begin
  DeleteFile(Atualizacao('instalando'));
  DeleteFile(Atualizacao('reabrir'));
end;

{ Primeiro pede para fechar, para o ponto do filme e as gravações serem guardados; só depois força.
  O botão de fechar pode só esconder o app perto do relógio, e por isso há um pedido próprio. }
procedure EncerrarPrograma;
var
  Codigo, Vez: Integer;
begin
  PostBroadcastMessage(RegisterWindowMessage('SharkTV.Sair'), 0, 0);
  Sleep(300);
  if Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM SharkTV.exe', '', SW_HIDE, ewWaitUntilTerminated, Codigo) and (Codigo = 0) then
  begin
    { As gravações têm até 5 segundos para fechar o arquivo. }
    for Vez := 1 to 12 do
    begin
      Sleep(500);
      if not Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM SharkTV.exe', '', SW_HIDE, ewWaitUntilTerminated, Codigo) or (Codigo <> 0) then
        Break;
    end;
  end;
  { O que sobra não respondeu ou é o ajudante da atualização, que não tem janela. }
  if Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM SharkTV.exe', '', SW_HIDE, ewWaitUntilTerminated, Codigo) and (Codigo = 0) then
    Sleep(500);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  EncerrarPrograma;
  DeleteFile(Atualizacao('reabrir'));
  ForceDirectories(Atualizacao(''));
  SaveStringToFile(Atualizacao('instalando'), '', False);
end;

procedure CurUninstallStepChanged(Etapa: TUninstallStep);
var
  Dados: String;
begin
  if Etapa = usUninstall then
    EncerrarPrograma;
  if Etapa = usPostUninstall then
  begin
    Dados := ExpandConstant('{userappdata}\SharkTV');
    if DirExists(Dados) and (SuppressibleMsgBox('Apagar também as listas, os favoritos e o histórico do SharkTV?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
      DelTree(Dados, True, True, True);
  end;
end;
