param(
    [string]$World = "Teste Infinity Core",
    [string]$Ctl = $(Join-Path $env:APPDATA "horizon-launcher\versions\nightly-2026-12-20-c666da0\horizon-ctl.exe"),
    [switch]$Attach
)

$ErrorActionPreference = "Stop"

$FacadeCable = @(422, 120, 400)
$FacadeStairsCable = @(422, 120, 404)
$FacadeStoneCable = @(420, 120, 404)
$FacadeStone = @(421, 120, 400)
$FacadeStairs = @(420, 120, 400)
$FacadeChest = @(423, 120, 402)
$FacadeKeys = @("facade_down", "facade_up", "facade_north", "facade_south", "facade_west", "facade_east")

function Invoke-Ctl {
    param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Arguments)
    $output = & $Ctl @Arguments 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "horizon-ctl $($Arguments -join ' ') failed ($LASTEXITCODE): $($output -join "`n")"
    }
    return (($output | Out-String).Trim())
}

function Invoke-CtlJson {
    param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Arguments)
    $text = Invoke-Ctl @Arguments
    if (-not $text) {
        return $null
    }
    return ($text | ConvertFrom-Json)
}

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) {
        throw "FAIL: $Message"
    }
    Write-Host "PASS: $Message"
}

function Assert-Equal {
    param($Actual, $Expected, [string]$Message)
    if ($Actual -ne $Expected) {
        throw "FAIL: $Message (expected '$Expected', got '$Actual')"
    }
    Write-Host "PASS: $Message"
}

function Set-CommandBlock {
    param([int[]]$Pos, [string]$Id)
    $result = Invoke-CtlJson command "setblock $($Pos[0]) $($Pos[1]) $($Pos[2]) $Id"
    if (-not $result.ok) {
        throw "setblock $($Pos -join ' ') $Id failed"
    }
}

function Get-BlockDataText {
    param([int[]]$Pos)
    $result = Invoke-CtlJson command "data get block $($Pos[0]) $($Pos[1]) $($Pos[2])"
    return (($result.chat | Out-String).Trim())
}

function Get-BlockDataPath {
    param([int[]]$Pos, [string]$Path)
    $result = Invoke-CtlJson command "data get block $($Pos[0]) $($Pos[1]) $($Pos[2]) $Path"
    return (($result.chat | Out-String).Trim())
}

function Get-FacadeKeyCount {
    param([string]$Text)
    $count = 0
    foreach ($key in $FacadeKeys) {
        if ($Text.Contains($key)) {
            $count++
        }
    }
    return $count
}

function Get-HeldFacade {
    $inv = Invoke-CtlJson inventory
    return $inv.held
}

function Get-FacadeCount {
    param([string]$Needle, [switch]$Ground)
    $inv = Invoke-CtlJson inventory
    $slots = @($inv.hotbar) + @($inv.main) + @($inv.offhand) + @($inv.carried)
    $total = 0
    foreach ($slot in $slots) {
        if ($slot -and $slot.item -eq "infinity_nexus_cables:facade" -and $slot.components -like "*$Needle*") {
            $total += [int]$slot.count
        }
    }
    if ($Ground) {
        $list = Invoke-CtlJson entities 16 item
        foreach ($entity in @($list.entities)) {
            if ($entity.item.item -eq "infinity_nexus_cables:facade" -and $entity.item.components -like "*$Needle*") {
                $total += [int]$entity.item.count
            }
        }
    }
    return $total
}

$launched = $false
try {
    if (-not $Attach) {
        & $Ctl launch --world $World --creative --render-distance 8 --wait | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "horizon-ctl launch failed ($LASTEXITCODE)"
        }
        $launched = $true
    }

    Invoke-CtlJson command 'fill 418 119 395 428 123 405 minecraft:air' | Out-Null
    Invoke-CtlJson command 'fill 418 119 395 428 119 405 minecraft:stone' | Out-Null
    Invoke-CtlJson command 'tp @s 424.5 120 401.5' | Out-Null
    Invoke-CtlJson wait 30 | Out-Null
    $route = Invoke-CtlJson goto 421 120 400 --near 2
    if (-not $route.arrived) {
        throw "goto facade area failed: $($route.warning)"
    }
    Invoke-CtlJson command 'tp @s 422.8 120 401.5' | Out-Null
    Invoke-CtlJson wait 5 | Out-Null

    Invoke-CtlJson command 'gamemode survival @s' | Out-Null
    Invoke-CtlJson command 'clear @s infinity_nexus_cables:facade' | Out-Null
    Invoke-CtlJson command 'clear @s infinity_nexus_cables:wrench' | Out-Null
    Set-CommandBlock $FacadeStone "minecraft:stone"
    Set-CommandBlock $FacadeStairs "minecraft:oak_stairs[facing=east,half=top]"
    Set-CommandBlock $FacadeChest "minecraft:chest"
    Set-CommandBlock $FacadeCable "infinity_nexus_cables:cable_item_t1"
    Set-CommandBlock $FacadeStairsCable "infinity_nexus_cables:cable_item_t1"
    Set-CommandBlock $FacadeStoneCable "infinity_nexus_cables:cable_item_t1"
    Invoke-CtlJson wait 10 | Out-Null
    Invoke-CtlJson command 'gamemode survival @s' | Out-Null

    # Copy stone into an empty facade.
    Invoke-CtlJson give infinity_nexus_cables:facade 2 | Out-Null
    Invoke-CtlJson wait 2 | Out-Null
    Invoke-CtlJson select infinity_nexus_cables:facade | Out-Null
    Invoke-CtlJson interact $FacadeStone[0] $FacadeStone[1] $FacadeStone[2] | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    $held = Get-HeldFacade
    Assert-True ($held.components -like '*minecraft:stone*') "empty facade copies stone"
    $messages = Invoke-CtlJson messages 3
    Assert-Equal $messages.actionbar "Facade copied: Stone" "copy sends the action bar"

    # Apply facade to a cable; survival consumes one item.
    $apply = Invoke-CtlJson interact $FacadeCable[0] $FacadeCable[1] $FacadeCable[2]
    Invoke-CtlJson wait 5 | Out-Null
    Assert-Equal ([int]$apply.inventory_change.'infinity_nexus_cables:facade') -1 "applying a facade consumes one item"
    $cableData = Get-BlockDataText $FacadeCable
    Assert-Equal (Get-FacadeKeyCount $cableData) 6 "cable stores all six facade keys"
    Assert-True ($cableData.Contains('Name: "minecraft:stone"')) "cable facade stores the block name"
    Assert-True ($cableData.Contains('[0.0d, 0.0d, 0.0d, 1.0d, 1.0d, 1.0d]')) "full facade publishes the full cube shape"
    Assert-True ($cableData.Contains('horizon:shapes')) "facade publishes block entity shapes"

    # Re-applying the same facade is a no-op.
    $repeat = Invoke-CtlJson interact $FacadeCable[0] $FacadeCable[1] $FacadeCable[2]
    Invoke-CtlJson wait 5 | Out-Null
    Assert-True (-not $repeat.inventory_change.'infinity_nexus_cables:facade') "re-applying the same facade consumes nothing"
    Assert-Equal (Get-FacadeKeyCount (Get-BlockDataText $FacadeCable)) 6 "re-applying keeps all facade keys"

    # Clone the cable facade into an empty facade item.
    Invoke-CtlJson command 'clear @s infinity_nexus_cables:facade' | Out-Null
    Invoke-CtlJson give infinity_nexus_cables:facade 1 | Out-Null
    Invoke-CtlJson wait 2 | Out-Null
    Invoke-CtlJson select infinity_nexus_cables:facade | Out-Null
    Invoke-CtlJson interact $FacadeCable[0] $FacadeCable[1] $FacadeCable[2] | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    $held = Get-HeldFacade
    Assert-True ($held.components -like '*minecraft:stone*') "empty facade clones the cable facade"
    Assert-Equal (Invoke-CtlJson messages 3).actionbar "Facade cloned: Stone" "clone sends the action bar"

    # Container blocks cannot be copied.
    Invoke-CtlJson interact $FacadeChest[0] $FacadeChest[1] $FacadeChest[2] | Out-Null
    Invoke-CtlJson close | Out-Null
    $held = Get-HeldFacade
    Assert-True ($held.components -like '*minecraft:stone*') "container block does not replace the held facade"

    # Stairs keep their block state properties through copy and apply.
    Invoke-CtlJson command 'clear @s infinity_nexus_cables:facade' | Out-Null
    Invoke-CtlJson give infinity_nexus_cables:facade 2 | Out-Null
    Invoke-CtlJson wait 2 | Out-Null
    Invoke-CtlJson select infinity_nexus_cables:facade | Out-Null
    Invoke-CtlJson interact $FacadeStairs[0] $FacadeStairs[1] $FacadeStairs[2] | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    $held = Get-HeldFacade
    Assert-True ($held.components -like '*minecraft:oak_stairs*' -and $held.components -like '*facing*east*' -and $held.components -like '*half*top*') "stairs facade copies block state properties"
    $stairsApply = Invoke-CtlJson interact $FacadeStairsCable[0] $FacadeStairsCable[1] $FacadeStairsCable[2]
    Invoke-CtlJson wait 5 | Out-Null
    Assert-Equal ([int]$stairsApply.inventory_change.'infinity_nexus_cables:facade') -1 "applying the stairs facade consumes one item"
    $stairsPath = Get-BlockDataPath $FacadeStairsCable "facade_up"
    Assert-True ($stairsPath.Contains('minecraft:oak_stairs') -and $stairsPath.Contains('facing: "east"') -and $stairsPath.Contains('half: "top"')) "cable facade keeps the stairs properties"
    $stairsData = Get-BlockDataText $FacadeStairsCable
    Assert-True ($stairsData.Contains('0.5d, 0.0d, 0.0d, 1.0d, 1.0d, 1.0d, 0.0d, 0.5d')) "stairs facade publishes the stairs shape"

    # Right-clicking a covered cable clones its facade instead of replacing it.
    Invoke-CtlJson command 'clear @s infinity_nexus_cables:facade' | Out-Null
    Invoke-CtlJson give infinity_nexus_cables:facade 2 | Out-Null
    Invoke-CtlJson wait 2 | Out-Null
    Invoke-CtlJson select infinity_nexus_cables:facade | Out-Null
    Invoke-CtlJson interact $FacadeStone[0] $FacadeStone[1] $FacadeStone[2] | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    $coveredClone = Invoke-CtlJson interact $FacadeStairsCable[0] $FacadeStairsCable[1] $FacadeStairsCable[2]
    Invoke-CtlJson wait 5 | Out-Null
    Assert-True (-not $coveredClone.inventory_change.'infinity_nexus_cables:facade') "covered cable clones instead of consuming"
    Assert-True ((Get-HeldFacade).components -like '*minecraft:oak_stairs*') "covered cable overwrites the held facade state"
    Assert-True ((Get-BlockDataText $FacadeStairsCable).Contains('minecraft:oak_stairs')) "covered cable keeps the stairs facade"

    # Shift + right click with a filled facade clears the held facade, not the cable.
    Invoke-CtlJson key shift down | Out-Null
    $sneakRight = Invoke-CtlJson state
    Assert-True $sneakRight.player.sneaking "shift is held before the facade right click"
    Invoke-CtlJson look-at-block $FacadeStairsCable[0] $FacadeStairsCable[1] $FacadeStairsCable[2] | Out-Null
    Invoke-CtlJson mouse right down | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    Invoke-CtlJson mouse right up | Out-Null
    Invoke-CtlJson key shift up | Out-Null
    Invoke-CtlJson wait 10 | Out-Null
    Assert-Equal (Invoke-CtlJson messages 3).actionbar "Facade cleared" "shift + right click clears the held facade"
    Assert-True (-not (Get-HeldFacade).components) "held facade state is cleared"
    Assert-True ((Get-BlockDataText $FacadeStairsCable).Contains('minecraft:oak_stairs')) "clearing the held facade leaves the cable facade"

    # Apply a full cube facade to an uncovered cable for the wrench clear test.
    Invoke-CtlJson command 'clear @s infinity_nexus_cables:facade' | Out-Null
    Invoke-CtlJson give infinity_nexus_cables:facade 2 | Out-Null
    Invoke-CtlJson wait 2 | Out-Null
    Invoke-CtlJson select infinity_nexus_cables:facade | Out-Null
    Invoke-CtlJson interact $FacadeStone[0] $FacadeStone[1] $FacadeStone[2] | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    $stoneApply = Invoke-CtlJson interact $FacadeStoneCable[0] $FacadeStoneCable[1] $FacadeStoneCable[2]
    Invoke-CtlJson wait 5 | Out-Null
    Assert-Equal ([int]$stoneApply.inventory_change.'infinity_nexus_cables:facade') -1 "applying the stone facade consumes one item"
    $stoneData = Get-BlockDataText $FacadeStoneCable
    Assert-True ($stoneData.Contains('Name: "minecraft:stone"') -and (Get-FacadeKeyCount $stoneData) -eq 6) "uncovered cable takes the stone facade"

    # Shift + wrench + left click clears the facade and drops it.
    Invoke-CtlJson command 'give @s infinity_nexus_cables:wrench 1' | Out-Null
    Invoke-CtlJson wait 2 | Out-Null
    Invoke-CtlJson select infinity_nexus_cables:wrench | Out-Null
    Invoke-CtlJson look-at-block $FacadeStoneCable[0] $FacadeStoneCable[1] $FacadeStoneCable[2] | Out-Null
    Invoke-CtlJson key shift down | Out-Null
    $sneak = Invoke-CtlJson state
    Assert-True $sneak.player.sneaking "shift is held before the wrench click"
    Invoke-CtlJson mouse left down | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    Invoke-CtlJson mouse left up | Out-Null
    Invoke-CtlJson key shift up | Out-Null
    Invoke-CtlJson wait 10 | Out-Null
    $afterClear = Invoke-CtlJson block $FacadeStoneCable[0] $FacadeStoneCable[1] $FacadeStoneCable[2]
    Assert-Equal $afterClear.block "infinity_nexus_cables:cable_item_t1" "wrench clear keeps the cable block"
    $clearedData = Get-BlockDataText $FacadeStoneCable
    Assert-Equal (Get-FacadeKeyCount $clearedData) 0 "wrench clear removes every facade key"
    Assert-True (-not $clearedData.Contains('horizon:shapes')) "wrench clear restores the declared shapes"
    Assert-Equal (Get-FacadeCount "minecraft:stone" -Ground) 2 "wrench clear drops the stone facade"

    # Breaking a covered cable drops the cable and its facade.
    Invoke-CtlJson command 'clear @s infinity_nexus_cables:facade' | Out-Null
    Invoke-CtlJson command 'setblock 422 120 400 minecraft:air' | Out-Null
    Set-CommandBlock $FacadeCable "infinity_nexus_cables:cable_item_t1"
    Invoke-CtlJson give infinity_nexus_cables:facade 2 | Out-Null
    Invoke-CtlJson wait 2 | Out-Null
    Invoke-CtlJson select infinity_nexus_cables:facade | Out-Null
    Invoke-CtlJson interact $FacadeStone[0] $FacadeStone[1] $FacadeStone[2] | Out-Null
    Invoke-CtlJson wait 5 | Out-Null
    $breakApply = Invoke-CtlJson interact $FacadeCable[0] $FacadeCable[1] $FacadeCable[2]
    Invoke-CtlJson wait 5 | Out-Null
    Assert-Equal ([int]$breakApply.inventory_change.'infinity_nexus_cables:facade') -1 "stone facade applied before the break test"
    Assert-Equal (Get-FacadeKeyCount (Get-BlockDataText $FacadeCable)) 6 "stone facade present before the break test"
    Invoke-CtlJson select 8 | Out-Null
    $broken = Invoke-CtlJson break $FacadeCable[0] $FacadeCable[1] $FacadeCable[2] --timeout 10
    Invoke-CtlJson wait 10 | Out-Null
    Assert-Equal $broken.block "minecraft:air" "covered cable breaks"
    Assert-Equal ([int]$broken.drops.'infinity_nexus_cables:facade') 1 "broken covered cable drops one facade"
    Assert-Equal ([int]$broken.drops.'infinity_nexus_cables:cable_item_t1') 1 "broken covered cable drops one cable"
    Assert-Equal ([int]$broken.picked_up.'infinity_nexus_cables:facade') 1 "broken covered cable picks up the facade drop"
    Assert-Equal (Get-FacadeCount "minecraft:stone") 2 "picked-up facade keeps the stone state"

    Write-Host "All facade smoke checks passed."
} finally {
    if ($launched) {
        try { Invoke-Ctl command 'gamemode creative @s' | Out-Null } catch { }
        try { Invoke-Ctl quit | Out-Null } catch { }
    }
}
