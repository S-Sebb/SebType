# Builds SebType's Windows text service and server (windows/, over core/):
#   windows/build.ps1 [-Out <dir>] [-Work <dir>] [-LlamaPrebuilt <dir>]
# Needs Visual Studio 2022 with C++, vcpkg ($env:VCPKG_INSTALLATION_ROOT), Python and git
# (GitHub's windows-2022 runner has them; .github/workflows/windows-setup.yml runs this). Writes
# sebtype-server.exe and sebtype.dll (64-bit), x86\sebtype.dll (for 32-bit apps), 中文's model chinese.gguf,
# 日本語's model japanese.gguf, SebType's zero-GPL dictionaries zh.dict, wb86.dict, and ja.dict, and
# licenses\, the licences of what the server links in and bundles, to -Out. -LlamaPrebuilt holds (or
# receives) prebuilt llama.cpp static libraries, headers and LICENSE so llama.cpp is not rebuilt on
# every run (#727).
param(
  [string]$Out = (Join-Path $PSScriptRoot '..\build\windows'),
  [string]$Work = (Join-Path $PSScriptRoot '..\build\windows-work'),
  [string]$LlamaPrebuilt = ''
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

Invoke-Checked 'make icons' { python -I "$src\make_icons.py" "$src\..\pc\icons" "$Work\icons" }

# OpenCC (required by core/CMakeLists.txt's sebtype-chinese target), with the C++ runtime linked in like
# everything else here. A release-only static triplet avoids unused Debug libs (#727).
$vcpkg = $env:VCPKG_INSTALLATION_ROOT
$triplet = 'x64-windows-static-rel'
$triplets = (New-Item -ItemType Directory -Force "$Work\triplets").FullName
Set-Content "$triplets\$triplet.cmake" @(
  'set(VCPKG_TARGET_ARCHITECTURE x64)'
  'set(VCPKG_CRT_LINKAGE static)'
  'set(VCPKG_LIBRARY_LINKAGE static)'
  'set(VCPKG_BUILD_TYPE release)'
)
Invoke-Checked 'vcpkg install' {
  & "$vcpkg\vcpkg.exe" install "--overlay-triplets=$triplets" "--host-triplet=$triplet" "opencc:$triplet"
}

# llama.cpp for 中文's and 日本語's models, at engines/sebtype-lm/fetch-llama.sh's commit: built standalone once into
# -LlamaPrebuilt (so llama.cpp enables MSBuild UseMultiToolTask and CI can cache the static libs, #727).
$llamaCommit = (Select-String -Path "$src\..\engines\sebtype-lm\fetch-llama.sh" -Pattern '^COMMIT=(\w+)').Matches[0].Groups[1].Value
if (-not $LlamaPrebuilt) { $LlamaPrebuilt = Join-Path $Work "llama-prebuilt-$($llamaCommit.Substring(0, 12))" }
New-Item -ItemType Directory -Force $LlamaPrebuilt | Out-Null
$LlamaPrebuilt = (Resolve-Path $LlamaPrebuilt).Path

$llamaLibs = 'llama.lib', 'ggml.lib', 'ggml-base.lib', 'ggml-cpu.lib'
$llamaFlags = @(
  '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded$<$<CONFIG:Debug>:Debug>'
  '-DBUILD_SHARED_LIBS=OFF'
  '-DLLAMA_BUILD_TESTS=OFF'
  '-DLLAMA_BUILD_TOOLS=OFF'
  '-DLLAMA_BUILD_EXAMPLES=OFF'
  '-DLLAMA_BUILD_SERVER=OFF'
  '-DLLAMA_BUILD_COMMON=OFF'
  '-DLLAMA_CURL=OFF'
  '-DGGML_OPENMP=OFF'
  '-DGGML_BACKEND_DL=OFF'
  '-DGGML_NATIVE=OFF'
  '-DGGML_CCACHE=OFF'
)
$llamaStamp = Join-Path $LlamaPrebuilt 'stamp.txt'
$llamaExpected = "$llamaCommit $($llamaFlags -join ' ')"
$llamaReady = (Test-Path $llamaStamp) -and ("$(Get-Content $llamaStamp -Raw)".Trim() -eq $llamaExpected) -and
  (Test-Path (Join-Path $LlamaPrebuilt 'LICENSE')) -and
  (Test-Path (Join-Path $LlamaPrebuilt 'include\llama.h')) -and
  -not ($llamaLibs | Where-Object { -not (Test-Path (Join-Path $LlamaPrebuilt "lib\$_")) })

if (-not $llamaReady) {
  $llama = "$Work\llama.cpp-$($llamaCommit.Substring(0, 12))"
  $haveCommit = $false
  if (Test-Path "$llama\CMakeLists.txt") {
    $head = (git -C $llama rev-parse HEAD 2>$null)
    if ($LASTEXITCODE -eq 0 -and $head -and $head.Trim() -eq $llamaCommit) { $haveCommit = $true }
  }
  if (-not $haveCommit) {
    if (Test-Path $llama) { Remove-Item -Recurse -Force $llama }
    Invoke-Checked 'init llama.cpp' { git -c core.autocrlf=false init -q $llama }
    Invoke-Checked 'fetch llama.cpp' { git -C $llama fetch -q --depth 1 https://github.com/ggml-org/llama.cpp $llamaCommit }
    Invoke-Checked 'check out llama.cpp' { git -C $llama -c core.autocrlf=false checkout -q FETCH_HEAD }
  }
  $llamaBuild = "$Work\llama-build-$($llamaCommit.Substring(0, 12))"
  if (Test-Path $llamaBuild) { Remove-Item -Recurse -Force $llamaBuild }
  Invoke-Checked 'configure llama.cpp' { cmake -S $llama -B $llamaBuild -A x64 @llamaFlags }
  Invoke-Checked 'build llama.cpp' { cmake --build $llamaBuild --config Release --target llama --parallel }
  if (Test-Path $llamaStamp) { Remove-Item -Force $llamaStamp }
  if (Test-Path "$LlamaPrebuilt\lib") { Remove-Item -Recurse -Force "$LlamaPrebuilt\lib" }
  if (Test-Path "$LlamaPrebuilt\include") { Remove-Item -Recurse -Force "$LlamaPrebuilt\include" }
  New-Item -ItemType Directory -Force "$LlamaPrebuilt\lib", "$LlamaPrebuilt\include" | Out-Null
  Copy-Item "$llamaBuild\src\Release\llama.lib" "$LlamaPrebuilt\lib\" -Force
  Copy-Item "$llamaBuild\ggml\src\Release\ggml.lib", "$llamaBuild\ggml\src\Release\ggml-base.lib", "$llamaBuild\ggml\src\Release\ggml-cpu.lib" "$LlamaPrebuilt\lib\" -Force
  Copy-Item -Recurse "$llama\include\*", "$llama\ggml\include\*" "$LlamaPrebuilt\include\" -Force
  Copy-Item "$llama\LICENSE" "$LlamaPrebuilt\LICENSE" -Force
  Set-Content $llamaStamp $llamaExpected
}

$common = @("-DSEBTYPE_ICONS=$Work\icons")
Invoke-Checked 'configure x64' {
  cmake -S $src -B "$Work\x64" -A x64 @common "-DCMAKE_TOOLCHAIN_FILE=$vcpkg\scripts\buildsystems\vcpkg.cmake" `
    "-DVCPKG_TARGET_TRIPLET=$triplet" "-DVCPKG_HOST_TRIPLET=$triplet" "-DVCPKG_OVERLAY_TRIPLETS=$triplets" `
    -DCMAKE_FIND_PACKAGE_PREFER_CONFIG=ON "-DLLAMA_PREBUILT=$LlamaPrebuilt"
}
Invoke-Checked 'build x64' { cmake --build "$Work\x64" --config Release --parallel }
Invoke-Checked 'candidate layout test' { & "$Work\x64\Release\candidate-layout-test.exe" }
Invoke-Checked 'pipe test' { & "$Work\x64\Release\pipe-test.exe" }
Invoke-Checked 'rime migrate test' { & "$Work\x64\Release\rime-migrate-test.exe" }
# 32-bit apps load a 32-bit text service; it reaches the 64-bit server over its pipe.
Invoke-Checked 'configure x86' { cmake -S $src -B "$Work\x86" -A Win32 @common -DSEBTYPE_TIP_ONLY=ON }
Invoke-Checked 'build x86' { cmake --build "$Work\x86" --config Release --parallel }

Copy-Item "$Work\x64\Release\sebtype-server.exe", "$Work\x64\Release\sebtype.dll", `
  "$src\..\engines\sebtype-lm\chinese.gguf", "$src\..\engines\sebtype-lm\japanese.gguf", `
  "$src\..\data\chinese\zh.dict", "$src\..\data\wubi\wb86.dict", "$src\..\data\japanese\ja.dict" $Out -Force
Copy-Item "$Work\x86\Release\sebtype.dll" "$Out\x86" -Force

# The licences of what the server links in and bundles (#544, #564, #565, #738): llama.cpp's (ggml's too)
# with the notices of the code ggml took from llamafile and YaRN, SebType's zero-GPL Chinese Pinyin,
# Wubi 86 & Japanese dictionary notices, and those of the vcpkg packages linked: OpenCC with marisa-trie,
# darts-clone and RapidJSON (not tclap: only OpenCC's tools).
$licences = New-Item -ItemType Directory -Force "$Out\licenses"
Copy-Item "$LlamaPrebuilt\LICENSE" "$licences\llama.cpp-LICENSE.txt" -Force
Copy-Item "$src\..\android\native\src\main\assets\licenses\Llamafile-sgemm-LICENSE.txt", `
  "$src\..\android\native\src\main\assets\licenses\YaRN-LICENSE.txt" $licences -Force
Copy-Item "$src\..\data\chinese\LICENSE" "$licences\zh-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\chinese\SOURCE.txt" "$licences\zh-dict-SOURCE.txt" -Force
Copy-Item "$src\..\data\wubi\LICENSE" "$licences\wb86-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\wubi\SOURCE.txt" "$licences\wb86-dict-SOURCE.txt" -Force
Copy-Item "$src\..\data\japanese\LICENSE" "$licences\ja-dict-LICENSE.txt" -Force
Copy-Item "$src\..\data\japanese\SOURCE.txt" "$licences\ja-dict-SOURCE.txt" -Force
foreach ($p in 'opencc', 'marisa-trie', 'darts-clone', 'rapidjson') {
  Copy-Item "$vcpkg\installed\$triplet\share\$p\copyright" "$licences\$p-LICENSE.txt" -Force
}
