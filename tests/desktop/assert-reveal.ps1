$ErrorActionPreference = 'Stop'
$folder = $env:MATCHA_REVEAL_FOLDER
$selected = $env:MATCHA_REVEAL_SELECTED
$fixtureRoot = [IO.Path]::GetDirectoryName($folder)
if ([IO.Path]::GetDirectoryName($fixtureRoot) -ne [IO.Path]::GetTempPath().TrimEnd('\') -or
    -not [IO.Path]::GetFileName($fixtureRoot).StartsWith('matcha-desktop-smoke-')) {
    throw 'Expected an isolated reveal fixture'
}
$shell = New-Object -ComObject Shell.Application
$deadline = [DateTime]::UtcNow.AddSeconds(15)
while ([DateTime]::UtcNow -lt $deadline) {
    foreach ($window in $shell.Windows()) {
        try {
            $document = $window.Document
            if ($document.Folder.Self.Path -ine $folder) { continue }
            $found = -not $selected
            foreach ($item in $document.SelectedItems()) {
                if ($item.Path -ieq $selected) { $found = $true }
            }
            if ($found) {
                # Close only the Explorer window opened for this unique fixture.
                $window.Quit()
                exit 0
            }
        } catch { continue }
    }
    Start-Sleep -Milliseconds 100
}
throw "Explorer did not open '$folder' and select '$selected'"
