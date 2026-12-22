# Builds SebType's pure-Rust Windows server (crates/sebtype-win-server, #870 Phase 4A) and
# TSF text services (crates/sebtype-win-tip -> sebtype.dll and sebtype-en.dll, x64 & x86,
# #870 Phase 4B):
#   windows/build.ps1 [-Out <dir>] [-Work <dir>]
# Needs Visual Studio 2022 MSVC linker, Rust/Cargo (x86_64-pc-windows-msvc & i686-pc-windows-msvc),
# and Python (GitHub's windows-2022 runner has them; .github/workflows/windows-setup.yml runs this).
# Writes sebtype-server.exe, sebtype.dll, and sebtype-en.dll (64-bit), x86\sebtype.dll and
# x86\sebtype-en.dll (for 32-bit apps), 中文's model chinese.sblm, 日本語's model japanese.sblm,
# SebType's zero-GPL dictionaries zh.dict, wb86.dict, and ja.dict, and licenses\ to -Out.
param(
  [string]$Out = (Join-Path $PSScriptRoot '..\build\windows'),
  [string]$Work = (Join-Path $PSScriptRoot '..\build\windows-work')
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Checked([string]$what, [scriptblock]$cmd) {
  & $cmd
  if ($LASTEXITCODE) { throw "$what failed with exit code $LASTEXITCODE" }
}

function Invoke-WithRustflags([string]$what, [string]$flags, [scriptblock]$cmd) {
  $prevRustflags = $env:RUSTFLAGS
  $env:RUSTFLAGS = $flags
  try {
    Invoke-Checked $what $cmd
  } finally {
    if ($null -eq $prevRustflags) { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue }
    else { $env:RUSTFLAGS = $prevRustflags }
  }
}

New-Item -ItemType Directory -Force $Out, "$Out\x86", $Work | Out-Null
$Out = (Resolve-Path $Out).Path
$Work = (Resolve-Path $Work).Path
$src = $PSScriptRoot
$repo = (Resolve-Path "$src\..").Path
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }

# Ensure 32-bit x86 MSVC std target is available for 32-bit apps (x86\sebtype*.dll).
$installedTargets = @(rustup target list --installed)
if ($LASTEXITCODE) { throw "rustup target list failed with exit code $LASTEXITCODE" }
if ($installedTargets -notcontains 'i686-pc-windows-msvc') {
  Invoke-Checked 'add i686-pc-windows-msvc target' { rustup target add i686-pc-windows-msvc }
}

# Pure-Rust unit & integration tests (named pipe, protocol, CoreGate, candidate layout, tray utils, .res writer).
Invoke-WithRustflags 'sebtype-win-server and sebtype-win-tip tests' '-D warnings' {
  cargo test --manifest-path "$repo\Cargo.toml" --profile ci-test --locked -p sebtype-win-server -p sebtype-win-tip
}

# Static-CRT release builds: x64 (server + both TSF DLLs) and x86 (both TSF DLLs for 32-bit apps).
$releaseFlags = '-D warnings -C target-feature=+crt-static'
Invoke-WithRustflags 'build x64 server and TSF DLLs' $releaseFlags {
  cargo build --manifest-path "$repo\Cargo.toml" --release --locked --target x86_64-pc-windows-msvc `
    -p sebtype-win-server -p sebtype-dll -p sebtype-en-dll
}
Invoke-WithRustflags 'build x86 TSF DLLs' $releaseFlags {
  cargo build --manifest-path "$repo\Cargo.toml" --release --locked --target i686-pc-windows-msvc `
    -p sebtype-dll -p sebtype-en-dll
}

$x64Dir = Join-Path $targetDir 'x86_64-pc-windows-msvc\release'
$x86Dir = Join-Path $targetDir 'i686-pc-windows-msvc\release'

# Verify PE architecture, static CRT imports, undecorated COM/TSF exports, and embedded resources on all 5 binaries.
Invoke-Checked 'verify PE imports, exports, and resources' {
  python -I -c @'
import struct, sys

EXPECTED_EXPORTS = {
    'DllGetClassObject',
    'DllCanUnloadNow',
    'DllRegisterServer',
    'DllUnregisterServer',
}
OPTIONAL_EXPORTS = {'DllMain', '_DllMain@12'}
FORBIDDEN_CRT = ('vcruntime140', 'msvcp140', 'concrt140')
FORBIDDEN_EN_GFX = ('d2d1.dll', 'dwrite.dll', 'shcore.dll', 'shlwapi.dll')

def verify_pe(path, expect_64, is_dll, forbid_gfx):
    data = open(path, 'rb').read()
    pe = struct.unpack_from('<I', data, 0x3c)[0]
    assert data[pe:pe+4] == b'PE\0\0', f'{path}: not a PE binary'
    nsec, = struct.unpack_from('<H', data, pe + 6)
    opt_sz, = struct.unpack_from('<H', data, pe + 20)
    opt = pe + 24
    magic, = struct.unpack_from('<H', data, opt)
    want_magic = 0x20b if expect_64 else 0x10b
    assert magic == want_magic, f'{path}: magic={magic:#x}, want {want_magic:#x}'
    dd_base = opt + (112 if expect_64 else 96)
    exp_rva, exp_sz = struct.unpack_from('<II', data, dd_base + 0)
    imp_rva, _ = struct.unpack_from('<II', data, dd_base + 8)
    rsrc_rva, rsrc_sz = struct.unpack_from('<II', data, dd_base + 16)
    secs = [struct.unpack_from('<IIII', data, opt + opt_sz + i * 40 + 8) for i in range(nsec)]

    def rva2off(rva):
        for vsize, vaddr, rsize, rptr in secs:
            if vaddr <= rva < vaddr + max(vsize, rsize):
                return rptr + (rva - vaddr)
        raise AssertionError(f'{path}: RVA {rva:#x} not mapped')

    def read_cstr(off):
        end = data.index(b'\0', off)
        return data[off:end].decode('ascii', 'replace')

    off = rva2off(imp_rva)
    dlls = []
    while True:
        desc = struct.unpack_from('<5I', data, off)
        if not any(desc):
            break
        dlls.append(read_cstr(rva2off(desc[3])).lower())
        off += 20
    assert 'kernel32.dll' in dlls, f'{path}: unexpected import table: {dlls}'
    bad_crt = [d for d in dlls if d.startswith(FORBIDDEN_CRT)]
    assert not bad_crt, f'{path}: dynamically imports VC++ runtime DLLs: {bad_crt}'
    if forbid_gfx:
        bad_gfx = [d for d in dlls if d in FORBIDDEN_EN_GFX]
        assert not bad_gfx, f'{path}: English passthrough DLL unexpectedly imports {bad_gfx}'

    exports = []
    if is_dll:
        assert exp_rva != 0 and exp_sz > 0, f'{path}: missing PE export directory'
        eoff = rva2off(exp_rva)
        num_names, = struct.unpack_from('<I', data, eoff + 24)
        names_rva, = struct.unpack_from('<I', data, eoff + 32)
        noff = rva2off(names_rva)
        for i in range(num_names):
            name_rva, = struct.unpack_from('<I', data, noff + i * 4)
            exports.append(read_cstr(rva2off(name_rva)))
        exp_set = set(exports)
        missing = EXPECTED_EXPORTS - exp_set
        extra = exp_set - EXPECTED_EXPORTS - OPTIONAL_EXPORTS
        assert not missing and not extra, (
            f'{path}: exports={sorted(exports)}, want {sorted(EXPECTED_EXPORTS)} '
            f'(optional {sorted(OPTIONAL_EXPORTS)})'
        )
        assert rsrc_rva != 0 and rsrc_sz > 0, f'{path}: missing embedded .rsrc section'

    kind = 'x64' if expect_64 else 'x86'
    print(f'verified {kind} {path}: imports={", ".join(sorted(set(dlls)))}' +
          (f'; exports={", ".join(sorted(exports))}; rsrc={rsrc_sz}B' if is_dll else ''))

x64_dir, x86_dir = sys.argv[1], sys.argv[2]
verify_pe(f'{x64_dir}\\sebtype-server.exe', True, False, False)
verify_pe(f'{x64_dir}\\sebtype.dll', True, True, False)
verify_pe(f'{x64_dir}\\sebtype_en.dll', True, True, True)
verify_pe(f'{x86_dir}\\sebtype.dll', False, True, False)
verify_pe(f'{x86_dir}\\sebtype_en.dll', False, True, True)
'@ $x64Dir $x86Dir
}

Copy-Item "$x64Dir\sebtype-server.exe", "$x64Dir\sebtype.dll", `
  "$src\..\engines\sebtype-lm\chinese.sblm", "$src\..\engines\sebtype-lm\japanese.sblm", `
  "$src\..\data\chinese\zh.dict", "$src\..\data\wubi\wb86.dict", "$src\..\data\japanese\ja.dict" $Out -Force
Copy-Item "$x64Dir\sebtype_en.dll" "$Out\sebtype-en.dll" -Force
Copy-Item "$x86Dir\sebtype.dll" "$Out\x86\sebtype.dll" -Force
Copy-Item "$x86Dir\sebtype_en.dll" "$Out\x86\sebtype-en.dll" -Force

# The licences of what the server bundles (#544, #564, #565, #738): SebType's zero-GPL Chinese Pinyin,
# Wubi 86 & Japanese dictionary notices (sebtype-lm, sebtype-server, and sebtype*.dll are SebType's own
# zero-third-party-crate Apache-2.0 Rust code).
$licences = New-Item -ItemType Directory -Force "$Out\licenses"
Copy-Item "$src\..\data\chinese\LICENSE" "$licences\zh-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\chinese\SOURCE.txt" "$licences\zh-dict-SOURCE.txt" -Force
Copy-Item "$src\..\data\wubi\LICENSE" "$licences\wb86-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\wubi\SOURCE.txt" "$licences\wb86-dict-SOURCE.txt" -Force
Copy-Item "$src\..\data\japanese\LICENSE" "$licences\ja-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\japanese\SOURCE.txt" "$licences\ja-dict-SOURCE.txt" -Force
