[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Executable,
    [switch]$Unregister
)

$ErrorActionPreference = 'Stop'
$root = 'HKCU:\Software\Classes\desktop-native'
$commandKey = "$root\shell\open\command"
$path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Executable)
$command = '"' + $path + '" --link "%1"'

if (Test-Path -LiteralPath $root) {
    $commandItem = Get-Item -LiteralPath $commandKey -ErrorAction SilentlyContinue
    if (!$commandItem -or $commandItem.GetValue('') -cne $command) {
        throw 'The desktop-native link handler is registered to a different installation.'
    }
    if ($Unregister -and $PSCmdlet.ShouldProcess('desktop-native links for the current user', 'Unregister')) {
        $keys = @($commandKey, "$root\shell\open", "$root\shell", $root)
        for ($index = 0; $index -lt $keys.Count; $index++) {
            $key = $keys[$index]
            $item = Get-Item -LiteralPath $key
            $expectedChildren = [int]($index -gt 0)
            $knownNames = if ($key -eq $root) { @('', 'URL Protocol') } elseif ($key -eq $commandKey) { @('') } else { @() }
            if ($item.SubKeyCount -ne $expectedChildren -or @($item.GetValueNames() | Where-Object { $_ -notin $knownNames }).Count -gt 0) {
                throw 'The handler contains additional registration data.'
            }
        }
        foreach ($key in $keys) { Remove-Item -LiteralPath $key }
    }
    return
}
if ($Unregister) { return }
if (!(Test-Path -LiteralPath $path -PathType Leaf) -or [IO.Path]::GetExtension($path) -ine '.exe') {
    throw 'Choose the installed Desktop Native executable.'
}
if ($PSCmdlet.ShouldProcess('desktop-native links for the current user', 'Register')) {
    New-Item -Path $root -Force | Out-Null
    Set-Item -LiteralPath $root -Value 'URL:Desktop Native repository link'
    New-ItemProperty -LiteralPath $root -Name 'URL Protocol' -Value '' -PropertyType String | Out-Null
    New-Item -Path $commandKey -Force | Out-Null
    Set-Item -LiteralPath $commandKey -Value $command
}
