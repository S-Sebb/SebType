# Builds SebType's Windows text services (windows/ via CMake) and pure-Rust server
# (crates/sebtype-win-server via Cargo, #870 Phase 4A):
#   windows/build.ps1 [-Out <dir>] [-Work <dir>]
# Needs Visual Studio 2022 with C++, Rust/Cargo, and Python
# (GitHub's windows-2022 runner has them; .github/workflows/windows-setup.yml runs this). Writes
# sebtype-server.exe, sebtype.dll, and sebtype-en.dll (64-bit), x86\sebtype.dll and x86\sebtype-en.dll
# (for 32-bit apps), 中文's model chinese.sblm,
# 日本語's model japanese.sblm, SebType's zero-GPL dictionaries zh.dict, wb86.dict, and ja.dict, and
# licenses\, the licences of what the server links in and bundles, to -Out.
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

New-Item -ItemType Directory -Force $Out, "$Out\x86", $Work | Out-Null
$Out = (Resolve-Path $Out).Path
$Work = (Resolve-Path $Work).Path
$src = $PSScriptRoot
$repo = (Resolve-Path "$src\..").Path
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }

Invoke-Checked 'make icons' { python -I "$src\make_icons.py" "$src\..\pc\icons" "$Work\icons" }

$common = @("-DSEBTYPE_ICONS=$Work\icons")
Invoke-Checked 'configure x64' {
  cmake -S $src -B "$Work\x64" -A x64 @common
}
Invoke-Checked 'build x64' { cmake --build "$Work\x64" --config Release --parallel }
Invoke-Checked 'candidate layout test' { & "$Work\x64\Release\candidate-layout-test.exe" }
Invoke-Checked 'tray util test' { & "$Work\x64\Release\tray-util-test.exe" }
Invoke-Checked 'pipe test' { & "$Work\x64\Release\pipe-test.exe" }

# Pure-Rust sebtype-server.exe tests (including live named-pipe round-trip tests) and static-CRT release build.
Invoke-Checked 'sebtype-win-server tests' {
  $prevRustflags = $env:RUSTFLAGS
  $env:RUSTFLAGS = '-D warnings'
  try {
    cargo test --manifest-path "$repo\Cargo.toml" --profile ci-test --locked -p sebtype-win-server
  } finally {
    if ($null -eq $prevRustflags) { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue }
    else { $env:RUSTFLAGS = $prevRustflags }
  }
}
Invoke-Checked 'build sebtype-server' {
  $prevRustflags = $env:RUSTFLAGS
  $env:RUSTFLAGS = '-D warnings -C target-feature=+crt-static'
  try {
    cargo build --manifest-path "$repo\Cargo.toml" --release --locked -p sebtype-win-server
  } finally {
    if ($null -eq $prevRustflags) { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue }
    else { $env:RUSTFLAGS = $prevRustflags }
  }
}
Invoke-Checked 'verify static CRT imports' {
  python -I -c @'
import struct, sys
data = open(sys.argv[1], 'rb').read()
pe = struct.unpack_from('<I', data, 0x3c)[0]
assert data[pe:pe+4] == b'PE\0\0', 'not a PE binary'
nsec, = struct.unpack_from('<H', data, pe + 6)
opt_sz, = struct.unpack_from('<H', data, pe + 20)
opt = pe + 24
magic, = struct.unpack_from('<H', data, opt)
imp_off = opt + (120 if magic == 0x20b else 104)
imp_rva, _ = struct.unpack_from('<II', data, imp_off)
secs = [struct.unpack_from('<IIII', data, opt + opt_sz + i * 40 + 8) for i in range(nsec)]
def rva2off(rva):
    for vsize, vaddr, rsize, rptr in secs:
        if vaddr <= rva < vaddr + max(vsize, rsize):
            return rptr + (rva - vaddr)
    raise AssertionError(f'RVA {rva:#x} not mapped')
off = rva2off(imp_rva)
dlls = []
while True:
    desc = struct.unpack_from('<5I', data, off)
    if not any(desc):
        break
    noff = rva2off(desc[3])
    end = data.index(b'\0', noff)
    dlls.append(data[noff:end].decode('ascii', 'replace').lower())
    off += 20
assert 'kernel32.dll' in dlls, f'unexpected import table: {dlls}'
bad = [d for d in dlls if d.startswith(('vcruntime140', 'msvcp140'))]
assert not bad, f'sebtype-server.exe dynamically imports VC++ runtime DLLs: {bad}'
print('static CRT verified; imports:', ', '.join(sorted(set(dlls))))
'@ "$targetDir\release\sebtype-server.exe"
}

# 32-bit apps load a 32-bit text service; it reaches the 64-bit server over its pipe.
Invoke-Checked 'configure x86' { cmake -S $src -B "$Work\x86" -A Win32 @common -DSEBTYPE_TIP_ONLY=ON }
Invoke-Checked 'build x86' { cmake --build "$Work\x86" --config Release --parallel }

Copy-Item "$targetDir\release\sebtype-server.exe", "$Work\x64\Release\sebtype.dll", "$Work\x64\Release\sebtype-en.dll", `
  "$src\..\engines\sebtype-lm\chinese.sblm", "$src\..\engines\sebtype-lm\japanese.sblm", `
  "$src\..\data\chinese\zh.dict", "$src\..\data\wubi\wb86.dict", "$src\..\data\japanese\ja.dict" $Out -Force
Copy-Item "$Work\x86\Release\sebtype.dll", "$Work\x86\Release\sebtype-en.dll" "$Out\x86" -Force

# The licences of what the server bundles (#544, #564, #565, #738): SebType's zero-GPL Chinese Pinyin,
# Wubi 86 & Japanese dictionary notices (sebtype-lm is SebType's own Apache-2.0 Rust runtime).
$licences = New-Item -ItemType Directory -Force "$Out\licenses"
Copy-Item "$src\..\data\chinese\LICENSE" "$licences\zh-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\chinese\SOURCE.txt" "$licences\zh-dict-SOURCE.txt" -Force
Copy-Item "$src\..\data\wubi\LICENSE" "$licences\wb86-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\wubi\SOURCE.txt" "$licences\wb86-dict-SOURCE.txt" -Force
Copy-Item "$src\..\data\japanese\LICENSE" "$licences\ja-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\japanese\SOURCE.txt" "$licences\ja-dict-SOURCE.txt" -Force
