param([string]$Renderer, [switch]$NativeFolder)

# 只在新建样本目录及隐藏的 Win32 桌面运行，不接管当前 Explorer。
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$output = (New-Item -ItemType Directory -Path (Join-Path $root "artifacts/desktop-integration-grid-$([guid]::NewGuid())")).FullName
$framework = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319'
$probe = Join-Path $output 'grid-test.exe'
$sources = (Get-ChildItem (Join-Path $root 'src-tauri/desktop-grid') -Filter '*.cs').FullName
$references = 'System.Windows.Forms', 'System.Drawing', 'System.Web.Extensions', 'System.Data', 'Accessibility' |
    ForEach-Object { "/reference:$_.dll" }
$references += 'UIAutomationClient', 'UIAutomationTypes', 'WindowsBase' |
    ForEach-Object { "/reference:$framework\WPF\$_.dll" }
Write-Output "隔离数据 $output"
$sources += (Get-Item -LiteralPath "$root\scripts\desktop-grid-test.cs", "$root\scripts\desktop-grid-test-display.cs").FullName
& "$framework/csc.exe" /nologo /platform:x64 /codepage:65001 /utf8output /optimize+ /main:GridAcceptance "/out:$probe" @references @sources
if ($LASTEXITCODE) { throw '格子验收程序编译失败。' }
& $probe --model "$output/model"
if ($LASTEXITCODE) { throw '格子布局、外观或文件引用检查失败。' }
if ($NativeFolder) {
    & $probe --native-folder $output
    if ($LASTEXITCODE) { throw 'Windows 文件视图、筛选或系统菜单检查失败。' }
}
if ($Renderer) {
    $exe = (Resolve-Path -LiteralPath $Renderer).Path
    if ([IO.Path]::GetFileName($exe) -ne 'SoulDeskGridWinUI.exe') { throw '请提供完整包的格子程序路径。' }
    # 渲染器只接受名称以 desktop-integration- 开头且带隔离标记的工作目录。
    & $probe --winui-surface $exe $output
    if ($LASTEXITCODE) {
        Get-ChildItem -Path "$output/deskbox-renderer-*/preview-startup.log" | ForEach-Object { Get-Content -LiteralPath $_.FullName -Tail 5 }
        throw '隐藏桌面的格子界面检查失败。'
    }
}
