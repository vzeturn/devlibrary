import { call } from '../wasm/hubCore';

/**
 * Prerequisites of the installer on Windows 7 / Server 2008 R2 (RT-2454): TLS 1.2 (Schannel and
 * .NET registry switches) and .NET Framework 4.5 or newer (4.8 offline installer). Spliced into
 * `./script.ts` as `__PREREQ_BLOCK__`; PowerShell 2.0 syntax, no backtick and no dollar-brace
 * (it lives in a raw template literal), ASCII only.
 *
 * The 4.8 installer is the one Microsoft publishes at `DOTNET48.url`. Windows 7 with .NET 3.5
 * cannot speak TLS 1.2 to Microsoft, so the hub streams the same file at
 * `/install/prereq/dotnet48.exe` (the hub accepts the old TLS the box has); the script checks the
 * size and the pinned SHA-256 (measured on the file Microsoft served on 2026-12-08) either way.
 */
export const DOTNET48 = {
  url: 'https://download.microsoft.com/download/f/3/a/f3a6af84-da23-40a5-8d1c-49cc10c8e76f/NDP48-x86-x64-AllOS-ENU.exe',
  sha256: '0a3a390c47e639d0f7fc65b21195fee6b7f65b066f80f70c60fab191d14b7e40',
  size: 121346568,
  /** The hub's path for the same file. */
  hubPath: '/install/prereq/dotnet48.exe',
} as const;


/** The Windows 7 / Server 2008 R2 SP1 x64 standalone package (KB976932) on Microsoft's update CDN (plain http). */
export const SP1_X64 = {
  url: 'http://download.windowsupdate.com/msdownload/update/software/svpk/2011/02/windows6.1-kb976932-x64_74865ef2562006e51d7f9333b4a8d45b7a749dab.exe',
  sha256: 'f4d1d418d91b1619688a482680ee032ffd2b65e420c6d2eaecf8aa3762aa64c8',
  size: 947070088,
  /** The Service Pack needs about 4 GB free besides the file. */
  minFreeBytes: 5368709120,
  hubPath: '/install/prereq/sp1-x64.exe',
} as const;

/** Fills the placeholders of the prerequisites block (the template lives in `crates/dl-hub-core`, RT-3590). */
export function prereqPairs(): string[] {
  return [
    '__DOTNET_URL__', DOTNET48.url,
    '__DOTNET_SHA256__', DOTNET48.sha256,
    '__DOTNET_SIZE__', String(DOTNET48.size),
    '__DOTNET_HUB_PATH__', DOTNET48.hubPath,
    '__SP1_URL__', SP1_X64.url,
    '__SP1_SHA256__', SP1_X64.sha256,
    '__SP1_SIZE__', String(SP1_X64.size),
    '__SP1_MIN_FREE__', String(SP1_X64.minFreeBytes),
    '__SP1_HUB_PATH__', SP1_X64.hubPath,
  ];
}

export function prereqBlock(): string {
  return call('script', 'prereq', ...prereqPairs());
}
