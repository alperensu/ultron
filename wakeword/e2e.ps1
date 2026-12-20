# Uçtan uca duman testi (kurulu kopyaya dokunmaz): yalıtılmış örnek (FISILTI_INSTANCE), sahte sürekli mikrofon akışı,
# kendi açtığımız Notepad. Notepad odakta değilse hiçbir şey yazılmaz (test atlanır). Pano başta kaydedilir, sonda geri konur.
param([string]$Exe, [string]$Wav, [string]$Name = 'e2e', [int]$Wait = 25, [string]$Mode = 'wake', [int]$AutoPressMs = 0, [string]$Extra = '')
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
Add-Type @'
using System; using System.Runtime.InteropServices;
public class W { [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
 [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool f); [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
 [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h); [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
 public static void Force(IntPtr h) { uint p; IntPtr fg = GetForegroundWindow(); uint ft = GetWindowThreadProcessId(fg, out p); uint me = GetCurrentThreadId();
   AttachThreadInput(me, ft, true); ShowWindow(h, 9); BringWindowToTop(h); SetForegroundWindow(h); AttachThreadInput(me, ft, false); } }
'@
$savedClip = try { [System.Windows.Forms.Clipboard]::GetText() } catch { $null }
$cfgDir = Join-Path $env:APPDATA "Fisilti-$Name"; New-Item -ItemType Directory -Force $cfgDir | Out-Null
$wakeOn = if ($Mode -eq 'wake') { 'true' } else { 'false' }
@"
language = "tr"
model = "ggml-large-v3-turbo.bin"
wake_word_enabled = $wakeOn
game_mode = "kapali"
auto_send = true
auto_end = true
silence_secs = 1.2
"@ | Set-Content -Encoding UTF8 (Join-Path $cfgDir 'config.toml')
$tf = Join-Path $env:TEMP 'e2e_target.txt'; Set-Content -Path $tf -Value '' -NoNewline
$np = Start-Process notepad -ArgumentList $tf -PassThru; Start-Sleep 3
$np = Get-Process notepad | Sort-Object StartTime | Select-Object -Last 1
$sh = New-Object -ComObject WScript.Shell
for ($k = 0; $k -lt 6; $k++) { [void]$sh.AppActivate($np.Id); [W]::Force($np.MainWindowHandle); Start-Sleep -Milliseconds 700
  $fg = [W]::GetForegroundWindow(); $fpid = 0; [void][W]::GetWindowThreadProcessId($fg, [ref]$fpid)
  if ((Get-Process -Id $fpid).ProcessName -eq 'Notepad') { break } }
if ((Get-Process -Id $fpid).ProcessName -ne 'Notepad') { "ATLANDI: Notepad odakta değil ($((Get-Process -Id $fpid).ProcessName))"; Stop-Process $np -Force; exit 2 }
$env:FISILTI_INSTANCE = $Name
$args2 = @('--fake-stream', $Wav, '--no-hook')
if ($AutoPressMs -gt 0) { $args2 += @('--auto-press-ms', $AutoPressMs) }
$p = Start-Process $Exe -ArgumentList $args2 -PassThru
$samples = @()
for ($i = 0; $i -lt $Wait; $i++) { Start-Sleep 1
  if ($i -ge 18 -and $i -le 40 -and ($i % 2 -eq 0)) { [W]::Force($np.MainWindowHandle) }
  $q = Get-Process -Id $p.Id -ErrorAction SilentlyContinue; if ($q) { $samples += "{0:N0}MB/{1:N1}s" -f ($q.WorkingSet64/1MB), $q.CPU } }
# Notepad metnini oku (UIA)
$text = ''
try {
  $el = [System.Windows.Automation.AutomationElement]::FromHandle($np.MainWindowHandle)
  $doc = $el.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Document)))
  if (-not $doc) { $doc = $el.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit))) }
  $text = $doc.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern).DocumentRange.GetText(-1)
} catch { $text = "UIA hatası: $_" }
Stop-Process $p -Force -ErrorAction SilentlyContinue; Stop-Process $np -Force -ErrorAction SilentlyContinue
if ($savedClip) { [System.Windows.Forms.Clipboard]::SetText($savedClip) }
"NOTEPAD_METNI_BASLA"; $text; "NOTEPAD_METNI_BITIS"; "uzunluk=$($text.Length) son5kod=$(($text.ToCharArray() | Select-Object -Last 5 | ForEach-Object { [int]$_ }) -join ',')"
"örnekler: " + ($samples[-3..-1] -join ' ')
Get-Content (Join-Path $env:LOCALAPPDATA "Fisilti-$Name\fisilti.log") -Tail 25
