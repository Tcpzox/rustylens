# Builds the release ZIP for this machine's architecture (x64), copies the store icon and
# writes dist/addons-entry.json with the finished ZIP's byte count and SHA-256.
param(
    [string]$Repo = $(if ($env:GITHUB_REPOSITORY) { $env:GITHUB_REPOSITORY } else { 'Tcpzox/rustylens' }),
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
if (-not $version) { throw 'No version in Cargo.toml' }
$tag = "v$version"

if (-not $SkipBuild) {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
}

$exe = Join-Path $PSScriptRoot 'target\release\rustylens.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "Missing $exe" }

$dist = Join-Path $PSScriptRoot 'dist'
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$zip = Join-Path $dist "rustylens-$version-x64.zip"
Remove-Item -LiteralPath $zip -ErrorAction SilentlyContinue

$stage = Join-Path ([IO.Path]::GetTempPath()) ("rustylens-stage-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'rustylens.exe')
    Compress-Archive -LiteralPath (Join-Path $stage 'rustylens.exe') -DestinationPath $zip -CompressionLevel Optimal
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}

$icon = Join-Path $dist 'rustylens-256.png'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'assets\rustylens-256.png') -Destination $icon -Force

$asset = Get-Item -LiteralPath $zip
$sha256 = (Get-FileHash -LiteralPath $asset.FullName -Algorithm SHA256).Hash.ToLowerInvariant()

$raw = "https://raw.githubusercontent.com/$Repo/$tag/assets"
$entry = [ordered]@{
    id           = 'rustylens'
    name         = 'RustyLens'
    version      = $version
    license      = 'MIT'
    source       = "https://github.com/$Repo"
    by           = 'community'
    author       = 'Tcpzox'
    experimental = $true
    files        = [ordered]@{
        x64 = [ordered]@{
            url    = "https://github.com/$Repo/releases/download/$tag/rustylens-$version-x64.zip"
            sha256 = $sha256
            size   = $asset.Length
        }
    }
    icon         = "https://github.com/$Repo/releases/download/$tag/rustylens-256.png"
    summary      = 'Shows what a file or folder really is: checksums, download marks, alternate streams, lockers and a peek inside.'
    description  = 'RustyLens inspects one file or folder you pick, drop or pass on the command line. It reads the real type from the bytes, shows size and size on disk, links, file ID, attributes and dates, lists NTFS alternate streams and the Zone.Identifier download mark, and names the programs holding the file open through Restart Manager. A peek shows text, hexadecimal bytes, image details or folder contents; SHA-256 and CRC-32 are computed in a streamed pass you can cancel. Unblock removes only the Zone.Identifier stream, and only when you press it. The program sends and receives nothing over the network. It writes only recent.json, at most six paths you opened, under %APPDATA%\rustylens (or RUSTYFILES_CONFIG_DIR\rustylens).'
    usage        = 'Install it and press Open, or drop a file or folder on the window. Pass a path on the command line to inspect it directly. Another file opens the picker, Copy report puts every shown value on the clipboard, F5 refreshes and Esc closes. Tab and Shift+Tab move between controls, Enter or Space activates one, Ctrl+O opens the picker and Ctrl+C copies the report. RustyLens follows rustyfiles'' theme, accent, font, text size and language (English and Turkish) live; without look.json it falls back to --theme, --lang and Windows. There are no settings. Remove leaves the recent list in %APPDATA%\rustylens; delete that folder to clear it. Unblock is the only change outside the program, and only on a file you choose.'
    locales      = [ordered]@{
        tr = [ordered]@{
            summary     = 'Bir dosyanın veya klasörün gerçekte ne olduğunu gösterir: sağlama toplamları, indirme işaretleri, alternatif akışlar, açan programlar ve içine bir bakış.'
            description = 'RustyLens seçtiğiniz, sürükleyip bıraktığınız veya komut satırında verdiğiniz tek bir dosyayı ya da klasörü inceler. Gerçek türü baytlardan okur; boyutu ve diskte kapladığı alanı, bağlantıları, dosya kimliğini, öznitelikleri ve tarihleri gösterir; NTFS alternatif akışlarını ve Zone.Identifier indirme işaretini listeler; dosyayı açık tutan programları Restart Manager ile adlandırır. İçine bakış metni, onaltılık baytları, resim bilgilerini veya klasör içeriğini gösterir; SHA-256 ve CRC-32 iptal edilebilen tek geçişte hesaplanır. Unblock yalnızca Zone.Identifier akışını siler ve yalnızca siz bastığınızda çalışır. Program ağ üzerinden hiçbir şey göndermez veya almaz. Yalnızca recent.json dosyasını, açtığınız en fazla altı yolu %APPDATA%\rustylens (veya RUSTYFILES_CONFIG_DIR\rustylens) altına yazar.'
            usage       = 'Kurup Open düğmesine basın ya da pencereye bir dosya veya klasör bırakın. Doğrudan incelemek için komut satırına bir yol yazın. Başka dosya seçiciyi açar, Raporu kopyala gösterilen tüm değerleri panoya kopyalar, F5 yeniler ve Esc kapatır. Tab ve Shift+Tab kontroller arasında gezinir, Enter veya Space seçili kontrolü çalıştırır, Ctrl+O seçiciyi açar ve Ctrl+C raporu kopyalar. RustyLens rustyfiles'' temasını, vurgu rengini, yazı tipini, metin boyutunu ve dilini (İngilizce ve Türkçe) canlı izler; look.json yoksa --theme, --lang ve Windows ayarlarına döner. Ayar sayfası yoktur. Kaldırma işlemi son açılanlar listesini %APPDATA%\rustylens içinde bırakır; silmek için o klasörü kaldırın. Program klasörü dışındaki tek değişiklik, yalnızca sizin seçtiğiniz dosyada Unblock ile yapılır.'
        }
    }
    screenshots  = @(
        "$raw/screenshot-file.png",
        "$raw/screenshot-download-mark.png",
        "$raw/screenshot-light-turkish.png",
        "$raw/screenshot-folder.png",
        "$raw/screenshot-live-appearance.png",
        "$raw/screenshot-locked.png"
    )
}

$entryPath = Join-Path $dist 'addons-entry.json'
$entry | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $entryPath -Encoding utf8NoBOM

Write-Output "version: $version"
Write-Output "zip:     $zip"
Write-Output "size:    $($asset.Length)"
Write-Output "sha256:  $sha256"
Write-Output "entry:   $entryPath"
