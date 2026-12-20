# Derleme ortamını hazırlar. Kullanım (noktalı çağırın ki değişkenler oturumda kalsın):
#   . .\scripts\derleme-ortami.ps1
# Ortamınıza göre aşağıdaki değişkenleri önceden ayarlayabilirsiniz; ayarlı olanlara dokunulmaz.
#   VULKAN_SDK        Vulkan SDK klasörü (README'deki glslc notuna bakın)
#   LIBCLANG_PATH     LLVM `bin` klasörü (libclang.dll burada olmalı)
#   CARGO_TARGET_DIR  Kısa bir derleme dizini (MSBuild MAX_PATH sorunu için; varsayılan: %SystemDrive%\ft)
if (-not $env:LIBCLANG_PATH) { $env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin' }
if (-not $env:VULKAN_SDK) { Write-Warning 'VULKAN_SDK ayarlı değil; whisper-rs Vulkan derlemesi bunu ister.' }
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = (Join-Path $env:SystemDrive 'ft') }
# bindgen, MSVC/Windows SDK başlıklarını bulamazsa BINDGEN_EXTRA_CLANG_ARGS ile -I yollarını elle verin.
Set-Location (Split-Path -Parent $PSScriptRoot)
