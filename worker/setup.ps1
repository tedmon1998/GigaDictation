param([switch]$UseSystemTorch)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$pythonPath = Join-Path $projectRoot '.venv/Scripts/python.exe'
if (-not (Test-Path -LiteralPath $pythonPath)) {
    if ($UseSystemTorch) { python -m venv --system-site-packages (Join-Path $projectRoot '.venv') }
    else { python -m venv (Join-Path $projectRoot '.venv') }
    if ($LASTEXITCODE -ne 0) { throw 'Не удалось создать окружение Python' }
}
& $pythonPath -m pip install -r (Join-Path $PSScriptRoot 'requirements.txt')
if ($LASTEXITCODE -ne 0) { throw 'Не удалось установить зависимости моделей' }
& $pythonPath (Join-Path $PSScriptRoot 'inference.py') --cache-dir (Join-Path $projectRoot 'work/models') --prepare
if ($LASTEXITCODE -ne 0) { throw 'Не удалось загрузить модели' }
