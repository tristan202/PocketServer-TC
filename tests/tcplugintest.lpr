program tcplugintest;

{ Checks bin\PocketServer.wfx64 (the Total Commander plugin) against the companion's desktop
  jar serving a scratch folder. Loads the DLL and calls its Fs* exports like TC does.
  Usage: tcplugintest <work folder> <companion-desktop.jar> [<java.exe>] }

{$mode objfpc}{$H+}
{$codepage utf8}

uses
  Windows, Classes, SysUtils, IniFiles, Process, PhoneClient, WfxPlugin;

const
  Port = 47230;
  DiscoveryPort = 47231;
  FS_FILE_OK = 0;
  FS_FILE_EXISTS = 1;
  FS_FILE_NOTFOUND = 2;
  FS_FILE_USERABORT = 5;
  FS_EXEC_OK = 0;
  FS_EXEC_SYMLINK = -2;
  FS_COPYFLAGS_OVERWRITE = 1;
  FS_COPYFLAGS_MOVE = 4;
  RT_Other = 0;

type
  TProgressProcW = function(PluginNr: Integer; SourceName, TargetName: PWideChar; PercentDone: Integer): Integer; stdcall;
  TLogProcW = procedure(PluginNr, MsgType: Integer; LogString: PWideChar); stdcall;
  TRequestProcW = function(PluginNr, RequestType: Integer; CustomTitle, CustomText, ReturnedText: PWideChar;
    MaxLen: Integer): BOOL; stdcall;
  TFsInitW = function(PluginNr: Integer; Progress: TProgressProcW; Log: TLogProcW; Request: TRequestProcW): Integer; stdcall;
  TFsFindFirstW = function(Path: PWideChar; var FindData: TWin32FindDataW): THandle; stdcall;
  TFsFindNextW = function(Hdl: THandle; var FindData: TWin32FindDataW): BOOL; stdcall;
  TFsFindClose = function(Hdl: THandle): Integer; stdcall;
  TFsExecuteFileW = function(MainWin: HWND; RemoteName, Verb: PWideChar): Integer; stdcall;
  TFsDeleteFileW = function(RemoteName: PWideChar): BOOL; stdcall;
  TFsGetFileW = function(RemoteName, LocalName: PWideChar; CopyFlags: Integer; RemoteInfo: Pointer): Integer; stdcall;
  TFsPutFileW = function(LocalName, RemoteName: PWideChar; CopyFlags: Integer): Integer; stdcall;
  TFsMkDirW = function(Path: PWideChar): BOOL; stdcall;
  TFsRemoveDirW = function(RemoteName: PWideChar): BOOL; stdcall;
  TFsRenMovFileW = function(OldName, NewName: PWideChar; Move, OverWrite: BOOL; RemoteInfo: Pointer): Integer; stdcall;
  TFsGetBackgroundFlags = function: Integer; stdcall;
  TFsExtractCustomIconW = function(RemoteName: PWideChar; ExtractFlags: Integer; var TheIcon: HICON): Integer; stdcall;
  TFsGetPreviewBitmapW = function(RemoteName: PWideChar; Width, Height: Integer; var Bitmap: HBITMAP): Integer; stdcall;
  TFsSetTimeW = function(RemoteName: PWideChar; CreationTime, LastAccessTime, LastWriteTime: PFileTime): BOOL; stdcall;

var
  Failures: Integer = 0;
  Checks: Integer = 0;
  Work, Jar, Java: string;
  Server: TProcess = nil;
  Lib: HMODULE;
  FsInitW: TFsInitW;
  FsFindFirstW: TFsFindFirstW;
  FsFindNextW: TFsFindNextW;
  FsFindClose: TFsFindClose;
  FsExecuteFileW: TFsExecuteFileW;
  FsDeleteFileW: TFsDeleteFileW;
  FsGetFileW: TFsGetFileW;
  FsPutFileW: TFsPutFileW;
  FsMkDirW: TFsMkDirW;
  FsRemoveDirW: TFsRemoveDirW;
  FsRenMovFileW: TFsRenMovFileW;
  FsSetTimeW: TFsSetTimeW;
  FsGetBackgroundFlags: TFsGetBackgroundFlags;
  FsSetDefaultParams: procedure(Dps: PFsDefaultParamStruct); stdcall;
  FsExtractCustomIconW: TFsExtractCustomIconW;
  FsGetPreviewBitmapW: TFsGetPreviewBitmapW;
  LogText: string = '';
  SlowThread: TThreadID = 0; // progress calls from this thread take 300 ms (a slow transfer)
  Messages: Integer = 0;
  AbortAfter: Integer = 0; // the progress callback cancels on this call (0 = never)
  ProgressCalls: Integer = 0;

procedure Check(Ok: Boolean; const What: string);
begin
  Inc(Checks);
  if Ok then WriteLn('   ok   ', What)
  else
  begin
    Inc(Failures);
    WriteLn('   FEJL ', What);
  end;
end;

function Progress(PluginNr: Integer; SourceName, TargetName: PWideChar; PercentDone: Integer): Integer; stdcall;
begin
  if GetCurrentThreadId = SlowThread then
  begin
    Sleep(300);
    Exit(0);
  end;
  Inc(ProgressCalls);
  if (AbortAfter > 0) and (ProgressCalls >= AbortAfter) then Result := 1 else Result := 0;
end;

procedure Log(PluginNr, MsgType: Integer; LogString: PWideChar); stdcall;
begin
  WriteLn('   log  ', UTF8Encode(UnicodeString(LogString)));
  LogText := LogText + UTF8Encode(UnicodeString(LogString)) + LineEnding;
end;

function Request(PluginNr, RequestType: Integer; CustomTitle, CustomText, ReturnedText: PWideChar;
  MaxLen: Integer): BOOL; stdcall;
var
  S: UnicodeString;
begin
  Result := True;
  if RequestType = RT_Other then
  begin
    S := '123456';
    StrPLCopy(ReturnedText, S, MaxLen - 1);
  end
  else Inc(Messages);
end;

procedure StartServer;
begin
  Server := TProcess.Create(nil);
  Server.Executable := Java;
  Server.Parameters.AddStrings(['-jar', Jar, '--root', Work + 'root', '--port', IntToStr(Port),
    '--token', 'x', '--code', '123456', '--name', 'Testphone', '--id', 'tc-test', '--version', '9.9.9',
    '--discovery', IntToStr(DiscoveryPort)]);
  Server.Options := [poNoConsole];
  Server.Execute;
  Sleep(2500);
end;

procedure StopServer;
begin
  if Server = nil then Exit;
  Server.Terminate(0);
  Server.WaitOnExit;
  FreeAndNil(Server);
end;

function Listing(const Path: UnicodeString): TStringList;
var
  H: THandle;
  D: TWin32FindDataW;
  S: string;
begin
  Result := TStringList.Create;
  H := FsFindFirstW(PWideChar(Path), D);
  if H = INVALID_HANDLE_VALUE then Exit;
  repeat
    S := UTF8Encode(UnicodeString(D.cFileName));
    if D.dwFileAttributes and FILE_ATTRIBUTE_DIRECTORY <> 0 then S := S + '/';
    Result.Values[S] := IntToStr(Int64(D.nFileSizeHigh) shl 32 or D.nFileSizeLow);
  until not FsFindNextW(H, D);
  FsFindClose(H);
end;

function Has(const Path: UnicodeString; const Name: string): Boolean;
var
  L: TStringList;
begin
  L := Listing(Path);
  try
    Result := L.IndexOfName(Name) >= 0;
  finally
    L.Free;
  end;
end;

procedure WriteBytes(const Name: string; Size: Integer; Seed: Integer = 0);
var
  F: TFileStream;
  B: TBytes;
  I: Integer;
begin
  ForceDirectories(ExtractFilePath(Name));
  SetLength(B, Size);
  for I := 0 to Size - 1 do B[I] := Byte((I + Seed) mod 251);
  F := TFileStream.Create(Name, fmCreate);
  try
    if Size > 0 then F.WriteBuffer(B[0], Size);
  finally
    F.Free;
  end;
end;

function Bytes(const Name: string): TBytes;
var
  F: TFileStream;
begin
  F := TFileStream.Create(Name, fmOpenRead or fmShareDenyNone);
  try
    SetLength(Result, F.Size);
    if F.Size > 0 then F.ReadBuffer(Result[0], F.Size);
  finally
    F.Free;
  end;
end;

function SameBytes(const A, B: string): Boolean;
var
  X, Y: TBytes;
begin
  if not (FileExists(A) and FileExists(B)) then Exit(False);
  X := Bytes(A);
  Y := Bytes(B);
  Result := (Length(X) = Length(Y)) and ((Length(X) = 0) or CompareMem(@X[0], @Y[0], Length(X)));
end;

{ The phone lists pairings by this name, so it says which program paired }
procedure TestPairName;
begin
  WriteLn('== pair name');
  Check(PairName('LAPTOP') = 'TidyTag (LAPTOP)', 'TidyTag pairs as TidyTag (PC)');
  Check(PairName('') = 'TidyTag', 'no computer name');
  PairAppName := 'Total Commander';
  Check(PairName('LAPTOP') = 'Total Commander (LAPTOP)', 'the plugin pairs as Total Commander (PC)');
  PairAppName := 'TidyTag';
end;

procedure TestRootAndPairing;
var
  Name: array[0..MAX_PATH - 1] of WideChar;
  R: Integer;
  L: TStringList;
begin
  WriteLn('== root and pairing');
  Check(Has('\', 'Add phone...') and not Has('\', 'Testphone'), 'empty root shows only Add phone...');
  StrPLCopy(Name, UnicodeString('\Add phone...'), MAX_PATH - 1);
  R := FsExecuteFileW(0, Name, 'open');
  Check((R = FS_EXEC_SYMLINK) and (UnicodeString(Name) = '\Testphone\'), 'pairing opens the new phone');
  Check(Has('\', 'Testphone'), 'paired phone in the root');
  StrPLCopy(Name, UnicodeString('\Testphone'), MAX_PATH - 1);
  R := FsExecuteFileW(0, Name, 'open');
  Check((R = FS_EXEC_SYMLINK) and (UnicodeString(Name) = '\Testphone\'), 'opening a phone enters it');
  L := Listing('\Testphone\');
  try
    Check((L.Values['Music/'] <> '') and (L.Values['top.bin'] = '1234'), 'phone root lists folders and sizes');
  finally
    L.Free;
  end;
  Check(Has('\Testphone\Music', 'a.mp3'), 'subfolder without trailing backslash');
end;

const
  Odd = 'Æble & pære #1+2 Ω.txt'; // Ω is outside the ANSI code page

function U(const S: string): UnicodeString;
begin
  Result := UTF8Decode(S);
end;

{ Last-write time in UTC from Windows for a local file. }
function LocalTime(const Name: string): Int64;
var
  A: TWin32FileAttributeData;
begin
  Result := -1;
  if GetFileAttributesExW(PWideChar(U(Name)), GetFileExInfoStandard, @A) then
    Result := Int64(A.ftLastWriteTime.dwHighDateTime) shl 32 or A.ftLastWriteTime.dwLowDateTime;
end;

{ Last-write time of Name as the plugin lists it in Dir. }
function ListedTime(const Dir, Name: string): Int64;
var
  H: THandle;
  D: TWin32FindDataW;
begin
  Result := -1;
  H := FsFindFirstW(PWideChar(U(Dir)), D);
  if H = INVALID_HANDLE_VALUE then Exit;
  repeat
    if UnicodeString(D.cFileName) = U(Name) then
      Result := Int64(D.ftLastWriteTime.dwHighDateTime) shl 32 or D.ftLastWriteTime.dwLowDateTime;
  until not FsFindNextW(H, D);
  FsFindClose(H);
end;

function Near(A, B: Int64): Boolean; // within 2 s
begin
  Result := (A > 0) and (B > 0) and (Abs(A - B) <= 20000000);
end;

const
  Jan2020 = Int64(132223104000000000); // 2020-01-01 00:00 UTC as a FILETIME

function FT(V: Int64): TFileTime;
begin
  Result.dwLowDateTime := DWORD(V);
  Result.dwHighDateTime := DWORD(V shr 32);
end;

procedure SetLocalTime2020(const Name: string);
var
  H: THandle;
  T: TFileTime;
begin
  T := FT(Jan2020);
  H := CreateFileW(PWideChar(U(Name)), FILE_WRITE_ATTRIBUTES, 0, nil, OPEN_EXISTING, 0, 0);
  SetFileTime(H, nil, nil, @T);
  CloseHandle(H);
end;

function Put(const Local, Remote: string; Flags: Integer): Integer;
begin
  ProgressCalls := 0;
  Result := FsPutFileW(PWideChar(U(Local)), PWideChar(U(Remote)), Flags);
end;

function Get(const Remote, Local: string; Flags: Integer): Integer;
begin
  ProgressCalls := 0;
  Result := FsGetFileW(PWideChar(U(Remote)), PWideChar(U(Local)), Flags, nil);
end;

const
  TSizes: array[0..1] of Integer = (0, 4194305); // empty, and one byte past a 4 MB block

procedure TestTransfer;
var
  Loc, Down, Up, N: string;
  Size: Integer;
  T: Int64;
begin
  WriteLn('== transfer');
  Loc := Work + 'local\';
  Down := Work + 'down\';
  Up := Work + 'root\Up\';
  ForceDirectories(Loc);
  ForceDirectories(Down);
  ForceDirectories(Up);
  for Size in TSizes do
  begin
    N := 's' + IntToStr(Size) + '.bin';
    WriteBytes(Loc + 's.bin', Size, 3);
    Check(Put(Loc + 's.bin', '\Testphone\Up\' + N, 0) = FS_FILE_OK, Format('upload %d bytes', [Size]));
    Check(SameBytes(Loc + 's.bin', Up + N), Format('uploaded %d bytes identical', [Size]));
    Check(Get('\Testphone\Up\' + N, Down + 's.bin', FS_COPYFLAGS_OVERWRITE) = FS_FILE_OK, Format('download %d bytes', [Size]));
    Check(SameBytes(Down + 's.bin', Up + N), Format('downloaded %d bytes identical', [Size]));
  end;

  WriteBytes(Loc + Odd, 3000, 1);
  SetLocalTime2020(Loc + Odd);
  Check(Put(Loc + Odd, '\Testphone\Up\' + Odd, 0) = FS_FILE_OK, 'upload a name with æøå & # +');
  Check(SameBytes(Loc + Odd, Up + Odd), 'odd name uploaded identical');
  Check(Near(LocalTime(Up + Odd), Jan2020), 'upload keeps the date');
  T := ListedTime('\Testphone\Up', Odd);
  Check(Near(T, Jan2020), 'listing shows the phone file date');
  Check(Get('\Testphone\Up\' + Odd, Down + Odd, 0) = FS_FILE_OK, 'download the odd name');
  Check(SameBytes(Down + Odd, Up + Odd) and Near(LocalTime(Down + Odd), Jan2020), 'downloaded identical with the date');
  Check(Get('\Testphone\Up\' + Odd, Down + Odd, 0) = FS_FILE_EXISTS, 'download over a local file asks first');
  Check(Get('\Testphone\Up\missing.txt', Down + 'missing.txt', 0) = FS_FILE_NOTFOUND, 'download of a missing file');

  WriteBytes(Loc + 'new.txt', 500, 7);
  Check(Put(Loc + 'new.txt', '\Testphone\Up\' + Odd, 0) = FS_FILE_EXISTS, 'upload over a file asks first');
  Check(SameBytes(Loc + Odd, Up + Odd), 'and leaves it untouched');

  WriteBytes(Loc + 'big.bin', 12 * 1048576, 9);
  AbortAfter := 2;
  Check(Put(Loc + 'big.bin', '\Testphone\Up\' + Odd, FS_COPYFLAGS_OVERWRITE) = FS_FILE_USERABORT, 'cancelled upload');
  AbortAfter := 0;
  Check(SameBytes(Loc + Odd, Up + Odd), 'cancelled upload leaves the target untouched');
  Check(Put(Loc + 'new.txt', '\Testphone\Up\' + Odd, FS_COPYFLAGS_OVERWRITE) = FS_FILE_OK, 'upload with overwrite');
  Check(SameBytes(Loc + 'new.txt', Up + Odd), 'overwrite replaces the target');

  WriteBytes(Up + 'big.bin', 12 * 1048576, 5);
  AbortAfter := 2;
  Check(Get('\Testphone\Up\big.bin', Down + 'big.bin', 0) = FS_FILE_USERABORT, 'cancelled download');
  AbortAfter := 0;
  Check(not FileExists(Down + 'big.bin'), 'cancelled download leaves no local file');

  Check(Put(Loc + 'new.txt', '\Testphone\Up\moved.txt', FS_COPYFLAGS_MOVE) = FS_FILE_OK, 'upload as move');
  Check(not FileExists(Loc + 'new.txt') and FileExists(Up + 'moved.txt'), 'move upload deletes the local file');
  Check(Get('\Testphone\Up\moved.txt', Down + 'moved.txt', FS_COPYFLAGS_MOVE) = FS_FILE_OK, 'download as move');
  Check(FileExists(Down + 'moved.txt') and not FileExists(Up + 'moved.txt'), 'move download deletes the phone file');
end;

type
  TDownload = class(TThread)
    Remote, Local: UnicodeString;
    Res: Integer;
    Running: Boolean;
  protected
    procedure Execute; override;
  end;

procedure TDownload.Execute;
begin
  SlowThread := GetCurrentThreadId;
  Res := FsGetFileW(PWideChar(Remote), PWideChar(Local), FS_COPYFLAGS_OVERWRITE, nil);
  Running := False;
end;

procedure SetDeleteOption(const V: string);
begin
  with TIniFile.Create(Work + 'pocketserver.ini') do
  try
    if V = '' then DeleteKey('Options', 'Delete') else WriteString('Options', 'Delete', V);
  finally
    Free;
  end;
end;

procedure TestTrash;
begin
  WriteLn('== delete: trash first');
  // the desktop storage refuses every trash request, like Android does for non-media files
  WriteBytes(Work + 'root\Up\t1.txt', 10, 0);
  LogText := '';
  Check(FsDeleteFileW('\Testphone\Up\t1.txt') and not FileExists(Work + 'root\Up\t1.txt'),
    'trash mode deletes a file the trash refuses');
  Check(Pos('Up/t1.txt: not accepted by the trash, deleted permanently', LogText) > 0, 'and says so in the log');
  SetDeleteOption('permanent');
  WriteBytes(Work + 'root\Up\t2.txt', 10, 0);
  LogText := '';
  Check(FsDeleteFileW('\Testphone\Up\t2.txt') and not FileExists(Work + 'root\Up\t2.txt'), 'permanent mode deletes');
  Check(Pos('trash', LogText) = 0, 'permanent mode does not try the trash');
  SetDeleteOption('');
  // Android keeps trashed files as .trashed-<time>-<name> in the same folder
  WriteBytes(Work + 'root\Up\.trashed-1799792570-t3.txt', 10, 0);
  Check(not Has('\Testphone\Up\', '.trashed-1799792570-t3.txt'), 'files in Android''s trash are not listed');
end;

function Icon(const Path: UnicodeString; Flags: Integer; out H: HICON): Integer;
var
  Buf: array[0..MAX_PATH - 1] of WideChar;
begin
  StrPLCopy(Buf, Path, MAX_PATH - 1);
  H := 0;
  Result := FsExtractCustomIconW(Buf, Flags, H);
end;

function Preview(const Path: UnicodeString; out Local: string): Integer;
var
  Buf: array[0..MAX_PATH - 1] of WideChar;
  B: HBITMAP;
begin
  StrPLCopy(Buf, Path, MAX_PATH - 1);
  B := 0;
  Result := FsGetPreviewBitmapW(Buf, 96, 96, B);
  Local := UTF8Encode(UnicodeString(PWideChar(@Buf[0])));
end;

function TempCount: Integer;
var
  R: TSearchRec;
begin
  Result := 0;
  if FindFirst(GetTempDir + 'PocketServer\*', faAnyFile, R) = 0 then
  begin
    repeat
      if R.Attr and faDirectory = 0 then Inc(Result);
    until FindNext(R) <> 0;
    FindClose(R);
  end;
end;

procedure TestIconsAndPreviews;
var
  H: HICON;
  L: string;
  N: Integer;
begin
  WriteLn('== icons and thumbnails');
  Check((Icon('\Testphone', 1, H) = 2) and (H <> 0), 'a paired phone has its own small icon');
  if H <> 0 then DestroyIcon(H);
  Check((Icon('\Testphone', 0, H) = 2) and (H <> 0), 'and a large one');
  if H <> 0 then DestroyIcon(H);
  Check((Icon('\Add phone...', 1, H) = 2) and (H <> 0), 'Add phone... has its own icon');
  if H <> 0 then DestroyIcon(H);
  Check(Icon('\Testphone\top.bin', 1, H) = 0, 'files on the phone use TC''s own icons');

  WriteBytes(Work + 'root\Up\pic.jpg', 70000, 2);
  Check(Preview('\Testphone\Up\pic.jpg', L) = 3 or 256, 'a picture is fetched for TC to make the thumbnail');
  Check(SameBytes(L, Work + 'root\Up\pic.jpg'), 'and the local copy is the picture');
  DeleteFile(L);
  Check(Preview('\Testphone\top.bin', L) = 0, 'no thumbnail for a non-picture');
  WriteBytes(Work + 'root\Up\huge.jpg', 31 * 1048576, 2);
  N := TempCount;
  Check((Preview('\Testphone\Up\huge.jpg', L) = 0) and (TempCount = N), 'a picture over 30 MB is not fetched');
end;

procedure TestBackground;
var
  D: TDownload;
  I, Ok, During: Integer;
begin
  WriteLn('== background copies');
  Check(FsGetBackgroundFlags() = 7, 'TC may copy in the background and asks the user');
  WriteBytes(Work + 'root\Up\bg.bin', 12 * 1048576, 4);
  D := TDownload.Create(True);
  D.Remote := '\Testphone\Up\bg.bin';
  D.Local := U(Work + 'down\bg.bin');
  D.Running := True;
  D.Start;
  Sleep(100);
  Ok := 0;
  During := 0;
  for I := 1 to 5 do
  begin
    if Has('\Testphone\', 'top.bin') then Inc(Ok);
    if D.Running then Inc(During);
  end;
  D.WaitFor;
  Check(Ok = 5, 'listing works during a transfer');
  Check(During >= 3, Format('listing during a transfer on another thread (%d of 5 while it ran)', [During]));
  Check((D.Res = FS_FILE_OK) and SameBytes(Work + 'down\bg.bin', Work + 'root\Up\bg.bin'), 'the background download is complete');
  D.Free;
  SlowThread := 0;
end;

procedure TestFolders;
var
  T: TFileTime;
begin
  WriteLn('== folders, rename, delete, time');
  Check(FsMkDirW('\Testphone\new\sub') and DirectoryExists(Work + 'root\new\sub'), 'mkdir with parents');
  WriteBytes(Work + 'root\new\a.txt', 10, 0);
  WriteBytes(Work + 'root\new\b.txt', 20, 0);
  Check(FsRenMovFileW('\Testphone\new\a.txt', '\Testphone\new\b.txt', True, False, nil) = FS_FILE_EXISTS,
    'rename onto an existing file asks first');
  Check(FsRenMovFileW('\Testphone\new\a.txt', '\Testphone\new\sub\c.txt', True, False, nil) = FS_FILE_OK,
    'move within the phone');
  Check(not FileExists(Work + 'root\new\a.txt') and FileExists(Work + 'root\new\sub\c.txt'), 'moved');
  Check(FsRenMovFileW('\Testphone\new\b.txt', '\Testphone\new\sub\d.txt', False, False, nil) = FS_FILE_OK,
    'copy within the phone');
  Check(SameBytes(Work + 'root\new\b.txt', Work + 'root\new\sub\d.txt'), 'copied identical');
  T := FT(Jan2020);
  Check(FsSetTimeW('\Testphone\new\b.txt', nil, nil, @T) and Near(LocalTime(Work + 'root\new\b.txt'), Jan2020), 'set time');
  Check(FsDeleteFileW('\Testphone\new\b.txt') and not FileExists(Work + 'root\new\b.txt'), 'delete a file');
  Check(not FsRemoveDirW('\Testphone\new\sub') and DirectoryExists(Work + 'root\new\sub'), 'rmdir refuses a full folder');
  Check(FsDeleteFileW('\Testphone\new\sub\c.txt') and FsDeleteFileW('\Testphone\new\sub\d.txt'), 'delete the rest');
  Check(FsRemoveDirW('\Testphone\new\sub') and not DirectoryExists(Work + 'root\new\sub'), 'rmdir an empty folder');
end;

procedure TestRenamePhone;
begin
  WriteLn('== rename a phone');
  Check(FsRenMovFileW('\Testphone', PWideChar(U('\Min Pixel æ')), True, False, nil) = FS_FILE_OK, 'rename in the root');
  Check(Has('\', 'Min Pixel æ') and not Has('\', 'Testphone'), 'root shows the new name only');
  Check(Has(U('\Min Pixel æ\'), 'top.bin'), 'the renamed phone opens');
  Check(FsRenMovFileW(PWideChar(U('\Min Pixel æ')), '\Add phone...', True, False, nil) = FS_FILE_EXISTS,
    'cannot take the name of Add phone...');
  Check(FsRenMovFileW(PWideChar(U('\Min Pixel æ')), '\Testphone', True, False, nil) = FS_FILE_OK, 'rename back');
  Check(Has('\', 'Testphone') and not Has('\', 'Min Pixel æ'), 'root shows the phone''s own name again');
end;

procedure TestVersion;
var
  Dll: UnicodeString;
  Size, H: DWORD;
  Buf: TBytes;
  Info: PVSFixedFileInfo;
  Len: UINT;
  V: string;
begin
  WriteLn('== version info');
  Dll := UTF8Decode(ExtractFilePath(ParamStr(0)) + 'PocketServer.wfx64');
  V := '';
  Size := GetFileVersionInfoSizeW(PWideChar(Dll), @H);
  if Size > 0 then
  begin
    SetLength(Buf, Size);
    if GetFileVersionInfoW(PWideChar(Dll), 0, Size, @Buf[0]) and VerQueryValueW(@Buf[0], '\', Pointer(Info), Len) then
      V := Format('%d.%d.%d.%d', [Info^.dwFileVersionMS shr 16, Info^.dwFileVersionMS and $FFFF,
        Info^.dwFileVersionLS shr 16, Info^.dwFileVersionLS and $FFFF]);
  end;
  Check(V = '1.1.0.0', 'the DLL says version 1.1.0.0 (' + V + ')');
end;

{ In TC the ini sits next to wincmd.ini: TC says where right after FsInit. }
procedure UseTcFolder(const Dir: string);
var
  Dps: TFsDefaultParamStruct;
begin
  FillChar(Dps, SizeOf(Dps), 0);
  Dps.Size := SizeOf(Dps);
  StrPLCopy(Dps.DefaultIniName, Dir + 'wincmd.ini', MAX_PATH - 1);
  FsSetDefaultParams(@Dps);
end;

procedure TestOldIniNextToWincmd;
begin
  ForceDirectories(Work + 'tc');
  with TStringList.Create do
  try
    Add('[Phones]');
    Add('old2-id=Old2|192.0.2.2|1|t');
    SaveToFile(Work + 'tc\tidytagphone.ini');
  finally
    Free;
  end;
  UseTcFolder(Work + 'tc\');
  Check(Has('\', 'Old2'), 'old ini next to wincmd.ini is copied too');
  UseTcFolder(Work); // back to the test's own ini (POCKETSERVER_INI is the same file)
  Check(not Has('\', 'Old2'), 'and the test''s own ini is used again');
end;

procedure TestAppVersion;
var
  I: TPhoneInfo;
  Ph: TPhone;
begin
  WriteLn('== the app''s version');
  I.Id := 'tc-test';
  I.Name := 'Testphone';
  I.Host := '127.0.0.1';
  I.Port := Port;
  Ph := TPhone.Create(I, 'x');
  try
    Check(Ph.AppVersion = '', 'unknown before the first answer');
    Ph.List('');
    Check(Ph.AppVersion = '9.9.9', 'read from the answer (' + Ph.AppVersion + ')');
  finally
    Ph.Free;
  end;
  Check(TooOldMessage('') = 'Pocket Server on the phone is too old (version unknown): 2.0.2 or newer is needed.',
    'too-old message without a version');
  Check(TooOldMessage('2.0.1') = 'Pocket Server on the phone is too old (version 2.0.1): 2.0.2 or newer is needed.',
    'too-old message with a version');
end;

procedure TestOldIni;
begin
  WriteLn('== pairings from TidyTag Phone 1.0');
  Check(Has('\', 'Old'), 'old ini is copied to pocketserver.ini');
  Check(FsDeleteFileW('\Old') and not Has('\', 'Old'), 'and the old phone can be forgotten');
  Check(FileExists(Work + 'tidytagphone.ini'), 'the old ini is left where it was');
end;

procedure TestForget;
begin
  WriteLn('== forget');
  Check(FsDeleteFileW('\Testphone'), 'delete in the root forgets the phone');
  Check(not Has('\', 'Testphone') and FileExists(Work + 'root\top.bin'), 'phone gone from root, files untouched');
end;

procedure TestUnreachable;
var
  T: QWord;
  H: THandle;
  D: TWin32FindDataW;
begin
  WriteLn('== unreachable');
  StopServer;
  T := GetTickCount64;
  H := FsFindFirstW('\Testphone\', D);
  Check(H = INVALID_HANDLE_VALUE, 'listing a stopped phone fails');
  Check(GetTickCount64 - T < 10000, 'and fails within 10 s');
  Check(Messages >= 1, 'the user is told to start the app');
end;

procedure Load(const Dll: string);
  function P(const N: string): Pointer;
  begin
    Result := GetProcAddress(Lib, PChar(N));
    if Result = nil then
    begin
      WriteLn('missing export ', N);
      Halt(1);
    end;
  end;
begin
  Lib := LoadLibrary(PChar(Dll));
  if Lib = 0 then
  begin
    WriteLn('cannot load ', Dll);
    Halt(1);
  end;
  Pointer(FsInitW) := P('FsInitW');
  Pointer(FsFindFirstW) := P('FsFindFirstW');
  Pointer(FsFindNextW) := P('FsFindNextW');
  Pointer(FsFindClose) := P('FsFindClose');
  Pointer(FsExecuteFileW) := P('FsExecuteFileW');
  Pointer(FsDeleteFileW) := P('FsDeleteFileW');
  Pointer(FsGetFileW) := P('FsGetFileW');
  Pointer(FsPutFileW) := P('FsPutFileW');
  Pointer(FsMkDirW) := P('FsMkDirW');
  Pointer(FsRemoveDirW) := P('FsRemoveDirW');
  Pointer(FsRenMovFileW) := P('FsRenMovFileW');
  Pointer(FsSetTimeW) := P('FsSetTimeW');
  Pointer(FsGetBackgroundFlags) := P('FsGetBackgroundFlags');
  Pointer(FsExtractCustomIconW) := P('FsExtractCustomIconW');
  Pointer(FsGetPreviewBitmapW) := P('FsGetPreviewBitmapW');
  P('FsInit');
  P('FsFindFirst');
  P('FsFindNext');
  P('FsGetDefRootName');
  Pointer(FsSetDefaultParams) := P('FsSetDefaultParams');
end;

begin
  if ParamCount < 2 then
  begin
    WriteLn('tcplugintest <work folder> <companion-desktop.jar> [<java.exe>]');
    Halt(2);
  end;
  SetMultiByteConversionCodePage(CP_UTF8); // string is UTF-8 here, as in TidyTag (LazUTF8)
  SetMultiByteRTLFileSystemCodePage(CP_UTF8);
  Work := IncludeTrailingPathDelimiter(ParamStr(1));
  Jar := ParamStr(2);
  if ParamCount >= 3 then Java := ParamStr(3) else Java := 'java';
  DeleteFile(Work + 'pocketserver.ini');
  // a pairing from 1.0 (TidyTag Phone) must survive the rename
  with TStringList.Create do
  try
    Add('[Phones]');
    Add('old-id=Old|192.0.2.1|1|t');
    SaveToFile(Work + 'tidytagphone.ini');
  finally
    Free;
  end;
  ForceDirectories(Work + 'root\Music');
  WriteBytes(Work + 'root\top.bin', 1234);
  WriteBytes(Work + 'root\Music\a.mp3', 5000);
  SetEnvironmentVariable('POCKETSERVER_INI', PChar(Work + 'pocketserver.ini')); // never TC's real ini
  SetEnvironmentVariable('POCKETSERVER_DISCOVERY_PORT', PChar(IntToStr(DiscoveryPort)));
  Load(ExtractFilePath(ParamStr(0)) + 'PocketServer.wfx64');
  FsInitW(1, @Progress, @Log, @Request);
  StartServer;
  try
    TestPairName;
    TestVersion;
    TestOldIni;
    TestAppVersion;
    TestOldIniNextToWincmd;
    TestRootAndPairing; // the code changes after a pairing: pair once
    TestTransfer;
    TestFolders;
    TestBackground;
    TestTrash;
    TestIconsAndPreviews;
    TestRenamePhone;
    TestUnreachable;
    TestForget;
  finally
    StopServer;
  end;
  WriteLn(Format('%d tjek, %d fejl', [Checks, Failures]));
  if Failures > 0 then Halt(1);
  WriteLn('ALLE TESTS OK');
end.
