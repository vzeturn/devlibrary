# oracle-flexgrid (RT-2195)

Our own minimal stand-in for the VSFlexGrid 8 Light ActiveX control (`vsflex8l.ocx`). It exists only so the
vendor tool `SMILECode.exe` (VB6) can open on the **POS WIN oracle test machine** and show its server code.
It is not part of the shipped dl-agent: it is not a Cargo crate, nothing in `src/` or `Cargo.toml` refers to
it, and the workspace gates never see it.

## What it is

- `VSFlexGrid.cs`: one C# 5 WinForms `UserControl` exposed to COM under the ids SMILECode.exe references
  (CLSID `{0F026C11-5A66-4C2B-87B5-88DDEBAE72A1}`, ProgID `VSFlex8LCtl.VSFlexGrid`, default interface
  `{2BB64F6E-D841-4FAB-BB3C-F1DAA34040E3}`, typelib `{1C0489F8-9EFD-423D-887A-315387F18C8F}` 1.0).
  SMILECode.exe calls the grid only late bound (IDispatch by DISPID), so the control answers every DISPID
  generically: a put stores the value under (DISPID, index args), a get returns it, and `OnPaint` draws the
  `TextMatrix` cells (DISPID 0x82) using `Rows` (7), `Cols` (8) and `ColWidth` (0x78). The saved vendor
  property stream is ignored (own `IPersistStreamInit`, `Load` = S_OK). Every call is logged to
  `%TEMP%\oracle-flexgrid.log`.
- `build.ps1`: builds with the 32-bit `csc.exe` of .NET Framework 4.x and registers with the 32-bit
  `RegAsm /codebase /tlb` (Windows ships both; nothing is downloaded).
- `evidence/`: screenshots from the oracle machine (SMILECode.exe open; server code shown).

No ComponentOne code or binary is used or downloaded. The ids and DISPIDs were read from SMILECode.exe only
to learn which control interface and members it needs. Licence logic was not analysed and no licence code is
generated.

## Why C# and not Rust

The brief prefers Rust i686-pc-windows-msvc. An ActiveX control that a VB6 form can host needs IOleObject,
IOleInPlaceObject/ActiveObject, IOleControl, IViewObject2, IPersistStreamInit/PropertyBag, IQuickActivate,
IConnectionPointContainer, IProvideClassInfo and a class factory with self-registration. In a Rust crate with
no third-party dependencies that is about 1,200+ lines of hand-written vtables, and the build Mac has no msvc
target or Windows SDK. WinForms' `Control` already implements all of those, and the compiler ships with
Windows, so the control is about 230 lines, built on the target machine itself. It is test tooling for the
oracle only and is never shipped.

## Register / unregister (Administrator PowerShell on the oracle)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1                 # build + register to C:\rt\flexgrid
powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1 -Unregister     # remove the registration
```

Then run `C:\SMILEServer\SMILECode.exe`: the window opens without error 339, `Connect SQL Server` fills the
grid and `Svr Code -->` shows the server code.

## Limits

Display only: no editing, sorting, events (the event interface is declared but never raised), printing or
typeinfo (`GetTypeInfoCount` = 0). Any member that is never set returns VT_EMPTY.
