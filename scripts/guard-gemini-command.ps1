# PreToolUse hook: enforce read-only protection on docs/gemini-command.md for all sub-agents.
# Only Gemini 4 (coordinator/brain) may write or edit docs/gemini-command.md.
# ASCII-only for PowerShell 5.1 safety.

$ErrorActionPreference = "SilentlyContinue"
$raw = [Console]::In.ReadToEnd()
if ([string]::IsNullOrWhiteSpace($raw)) {
    exit 0
}

try {
    $payload = $raw | ConvertFrom-Json
} catch {
    exit 0
}

$tool = [string]$payload.tool_name
$inputJson = ($payload.tool_input | ConvertTo-Json -Compress -Depth 6)

function Deny-Edit([string]$why) {
    $resp = @{
        decision = "deny"
        reason   = $why
    } | ConvertTo-Json -Compress
    [Console]::Out.WriteLine($resp)
    exit 2
}

$targetPattern = 'gemini-command\.md'

# Block direct file write/edit tools targeting gemini-command.md
if ($tool -in @("Write", "Edit", "NotebookEdit")) {
    $filePath = [string]$payload.tool_input.file_path
    $nbPath = [string]$payload.tool_input.notebook_path
    if (($filePath -match $targetPattern) -or ($nbPath -match $targetPattern) -or ($inputJson -match $targetPattern)) {
        Deny-Edit "docs/gemini-command.md is READ-ONLY for sub-agents. Only Gemini 4 may write or edit it."
    }
    exit 0
}

# Block shell commands that attempt to mutate/overwrite/remove/rename gemini-command.md
# or run destructive git commands that could discard uncommitted workspace edits.
if ($tool -in @("Cmd", "PowerShell", "Bash")) {
    $cmdText = [string]$payload.tool_input.command
    if ($cmdText -match '\bgit\s+(checkout|restore|reset|clean)\b') {
        Deny-Edit "Destructive git commands (checkout/restore/reset/clean) are forbidden for sub-agents to protect uncommitted workspace edits."
    }
    if ($cmdText -match $targetPattern) {
        $mutating = '(>|>>|\bSet-Content\b|\bAdd-Content\b|\bOut-File\b|\bWriteAllText\b|\bWriteAllLines\b|\bRemove-Item\b|\bRename-Item\b|\bMove-Item\b|\bCopy-Item\b|\bdel\b|\berase\b|\bren\b|\brename\b|\bmove\b|\brm\b|\bmv\b|\btee\b|\bsed\s+-i\b)'
        if ($cmdText -match $mutating) {
            Deny-Edit "Shell mutation of docs/gemini-command.md is forbidden for sub-agents. Only Gemini 4 may edit it."
        }
    }
}

exit 0
