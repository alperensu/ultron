# Windows OneCore (WinRT) seslendirme: görev listesi JSON -> WAV dosyaları.
# Görev: {voice, lang, text, rate, pitch, out}. Kullanım: powershell -File win_tts.ps1 görevler.json
param([string]$JobFile)
Add-Type -AssemblyName System.Runtime.WindowsRuntime
[void][Windows.Media.SpeechSynthesis.SpeechSynthesizer,Windows.Media.SpeechSynthesis,ContentType=WindowsRuntime]
[void][Windows.Storage.Streams.DataReader,Windows.Storage.Streams,ContentType=WindowsRuntime]
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | ? { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($op, $type) { $t = $asTask.MakeGenericMethod($type).Invoke($null, @($op)); $t.Wait(-1) | Out-Null; $t.Result }
$jobs = Get-Content -Raw -Encoding UTF8 $JobFile | ConvertFrom-Json
$syn = New-Object Windows.Media.SpeechSynthesis.SpeechSynthesizer
$voices = @{}; [Windows.Media.SpeechSynthesis.SpeechSynthesizer]::AllVoices | % { $voices[$_.DisplayName.Split(' ')[1]] = $_ }
$n = 0
foreach ($j in $jobs) {
  $syn.Voice = $voices[$j.voice]
  $txt = [System.Security.SecurityElement]::Escape($j.text)
  $ssml = "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='$($j.lang)'><prosody rate='$($j.rate)' pitch='$($j.pitch)'>$txt</prosody></speak>"
  try {
    $st = Await ($syn.SynthesizeSsmlToStreamAsync($ssml)) ([Windows.Media.SpeechSynthesis.SpeechSynthesisStream])
    $rd = New-Object Windows.Storage.Streams.DataReader($st.GetInputStreamAt(0))
    [void](Await ($rd.LoadAsync([uint32]$st.Size)) ([uint32]))
    $buf = New-Object byte[] $st.Size; $rd.ReadBytes($buf)
    [System.IO.File]::WriteAllBytes($j.out, $buf); $n++
  } catch { Write-Output "HATA $($j.out): $_" }
}
Write-Output "tamam $n"
