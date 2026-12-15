# RT-2195: build and register oracle-flexgrid on the Windows oracle machine (run as Administrator).
# Uses only what .NET Framework 4.x ships with Windows: the 32-bit csc.exe and RegAsm.exe.
param([string]$Out = "C:\rt\flexgrid", [switch]$Unregister)
$ErrorActionPreference = 'Stop'
$fw = "$env:WINDIR\Microsoft.NET\Framework\v4.0.30319"   # 32-bit Framework: SMILECode.exe is a 32-bit VB6 process
$dll = Join-Path $Out 'VSFlex8LCtl.dll'
$tlb = Join-Path $Out 'VSFlex8LCtl.tlb'
if ($Unregister) {
  & "$fw\RegAsm.exe" /nologo /unregister /tlb:$tlb $dll
  exit $LASTEXITCODE
}
New-Item -ItemType Directory -Force -Path $Out | Out-Null
& "$fw\csc.exe" /nologo /target:library /platform:x86 /optimize+ /out:$dll /r:System.Windows.Forms.dll /r:System.Drawing.dll (Join-Path $PSScriptRoot 'VSFlexGrid.cs')
if ($LASTEXITCODE -ne 0) { throw "csc failed: $LASTEXITCODE" }
& "$fw\RegAsm.exe" /nologo /codebase /tlb:$tlb $dll
if ($LASTEXITCODE -ne 0) { throw "RegAsm failed: $LASTEXITCODE" }
Write-Output "registered $dll and $tlb"
