param(
    [string]$World = "Teste Infinity Core",
    [string]$Ctl = $(Join-Path $env:APPDATA "horizon-launcher\versions\nightly-2026-12-20-c666da0\horizon-ctl.exe"),
    [switch]$Attach
)

$ErrorActionPreference = "Stop"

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

function Set-Block {
    param([int]$X, [int]$Y, [int]$Z, [string]$Id)
    $result = Invoke-CtlJson setblock $X $Y $Z $Id
    if (-not $result.ok) {
        throw "setblock $X $Y $Z $Id failed"
    }
}

function Get-BlockState {
    param([int]$X, [int]$Y, [int]$Z)
    return (Invoke-CtlJson block $X $Y $Z).state
}

function Assert-Equal {
    param($Actual, $Expected, [string]$Message)
    if ($Actual -ne $Expected) {
        throw "FAIL: $Message (expected '$Expected', got '$Actual')"
    }
    Write-Host "PASS: $Message"
}

function Clear-Row {
    param([int]$XFrom, [int]$XTo, [int]$Y, [int]$Z)
    for ($x = $XFrom; $x -le $XTo; $x++) {
        Set-Block $x $Y $Z "minecraft:air"
    }
}

function Get-ItemCount {
    param([int]$X, [int]$Y, [int]$Z, [string]$Item)
    $container = Invoke-CtlJson container $X $Y $Z
    $count = 0
    foreach ($slot in $container.slots) {
        if ($slot -and $slot.item -eq $Item) {
            $count += [int]$slot.count
        }
    }
    return $count
}

function Get-PigCountAt {
    param([int]$X, [int]$Y, [int]$Z)
    $list = Invoke-CtlJson entities 12 pig
    return @($list.entities | Where-Object {
        $_.type -eq "minecraft:pig" -and
        $_.pos[0] -ge $X -and $_.pos[0] -lt ($X + 1) -and
        $_.pos[1] -ge $Y -and $_.pos[1] -lt ($Y + 1) -and
        $_.pos[2] -ge $Z -and $_.pos[2] -lt ($Z + 1)
    }).Count
}

function Get-StoneCount {
    param([int]$X, [int]$Y, [int]$Z)
    return Get-ItemCount $X $Y $Z "minecraft:stone"
}

function Merge-Block {
    param([int]$X, [int]$Y, [int]$Z, [string]$Nbt)
    Invoke-CtlJson command "data merge block $X $Y $Z $Nbt" | Out-Null
}

function Set-ItemRow {
    param([int]$Y, [int]$Z)
    Set-Block 400 $Y $Z "minecraft:chest"
    for ($x = 401; $x -le 404; $x++) {
        Set-Block $x $Y $Z "infinity_nexus_cables:cable_item_t1"
    }
    Set-Block 405 $Y $Z "minecraft:chest"
}

$y = 120
$itemZ = 300
$fluidZ = 304
$redstoneZ = 308
$itemFilterZ = 312
$itemNbtZ = 316
$itemSlotZ = 320
$itemKeepZ = 324
$itemEmptyFilterZ = 328
$distNearestZ = 350
$distRoundRobinZ = 354
$entityZ = 364
$itemRows = @($itemZ, $fluidZ, $redstoneZ, $itemFilterZ, $itemNbtZ, $itemSlotZ, $itemKeepZ, $itemEmptyFilterZ, $distNearestZ, $distRoundRobinZ, $entityZ)

function Set-BranchRow {
    param([int]$Z)
    Clear-Row 400 405 $y $Z
    Set-Block 402 $y ($Z + 1) "minecraft:air"
    Set-Block 401 $y $Z "minecraft:chest"
    Set-Block 402 $y $Z "infinity_nexus_cables:cable_item_t1"
    Set-Block 403 $y $Z "minecraft:chest"
    Set-Block 402 $y ($Z + 1) "minecraft:chest"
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
    Invoke-CtlJson command 'tp @s 400 130 312' | Out-Null
    Invoke-CtlJson wait 40 | Out-Null
    foreach ($z in $itemRows) {
        Clear-Row 400 405 $y $z
    }

    # Item: source chest -> 4 item cables -> target chest.
    Set-Block 400 $y $itemZ "minecraft:chest"
    Set-Block 401 $y $itemZ "infinity_nexus_cables:cable_item_t1"
    Set-Block 402 $y $itemZ "infinity_nexus_cables:cable_item_t1"
    Set-Block 403 $y $itemZ "infinity_nexus_cables:cable_item_t1"
    Set-Block 404 $y $itemZ "infinity_nexus_cables:cable_item_t1"
    Set-Block 405 $y $itemZ "minecraft:chest"
    Invoke-CtlJson container 400 $y $itemZ minecraft:stone 10 | Out-Null
    Invoke-CtlJson command 'data merge block 401 120 300 {face_west:{item:{enabled:1b,mode:\"EXTRACT\"}}}' | Out-Null
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-StoneCount 400 $y $itemZ) 0 "item source chest emptied"
    Assert-Equal (Get-StoneCount 405 $y $itemZ) 10 "item target chest received 10 stone"

    # Item filters: empty inverted filter still allows transfers.
    Set-ItemRow $y $itemEmptyFilterZ
    Invoke-CtlJson container 400 $y $itemEmptyFilterZ minecraft:stone 6 | Out-Null
    Merge-Block 401 $y $itemEmptyFilterZ '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",filter:{enabled:1b,inverted:1b}}}}'
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-StoneCount 400 $y $itemEmptyFilterZ) 0 "empty inverted filter allows all items"
    Assert-Equal (Get-StoneCount 405 $y $itemEmptyFilterZ) 6 "empty inverted filter target received 6 stone"

    # Item filter with nbtMatch=false ignores template components.
    Set-ItemRow $y $itemFilterZ
    Invoke-CtlJson container 400 $y $itemFilterZ minecraft:stone 4 | Out-Null
    Merge-Block 401 $y $itemFilterZ '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",filter:{enabled:1b,inverted:0b,nbtMatch:0b,ignoreDurability:0b,items:[{item:\"minecraft:stone\",components:{\"minecraft:damage\":5}}]}}}}'
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-StoneCount 400 $y $itemFilterZ) 0 "nbtMatch=false ignores template components"
    Assert-Equal (Get-StoneCount 405 $y $itemFilterZ) 4 "nbtMatch=false target received plain stone"

    # Item filter with nbtMatch=true matches item damage and honors ignoreDurability.
    Set-ItemRow $y $itemNbtZ
    Invoke-CtlJson command "item replace block 400 $y $itemNbtZ container.0 with minecraft:iron_pickaxe 1" | Out-Null
    Invoke-CtlJson command "item replace block 400 $y $itemNbtZ container.1 with minecraft:iron_pickaxe 1" | Out-Null
    Invoke-CtlJson command "item replace block 400 $y $itemNbtZ container.2 with minecraft:iron_pickaxe 1" | Out-Null
    Invoke-CtlJson command "item replace block 400 $y $itemNbtZ container.3 with minecraft:iron_pickaxe[minecraft:damage=5] 1" | Out-Null
    Merge-Block 401 $y $itemNbtZ '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",filter:{enabled:1b,inverted:0b,nbtMatch:1b,ignoreDurability:0b,items:[{item:\"minecraft:iron_pickaxe\",components:{\"minecraft:damage\":5b}}]}}}}'
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-ItemCount 400 $y $itemNbtZ "minecraft:iron_pickaxe") 3 "nbtMatch=true compares damage through the component codec"
    Assert-Equal (Get-ItemCount 405 $y $itemNbtZ "minecraft:iron_pickaxe") 1 "nbtMatch=true target received damaged pickaxe"
    Merge-Block 401 $y $itemNbtZ '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",filter:{enabled:1b,inverted:0b,nbtMatch:1b,ignoreDurability:0b,items:[{item:\"minecraft:iron_pickaxe\",components:{\"minecraft:damage\":999}}]}}}}'
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-ItemCount 400 $y $itemNbtZ "minecraft:iron_pickaxe") 3 "exact filter leaves plain pickaxes with different template damage"
    Assert-Equal (Get-ItemCount 405 $y $itemNbtZ "minecraft:iron_pickaxe") 1 "exact filter does not move plain pickaxes"
    Merge-Block 401 $y $itemNbtZ '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",filter:{enabled:1b,inverted:0b,nbtMatch:1b,ignoreDurability:1b,items:[{item:\"minecraft:iron_pickaxe\",components:{\"minecraft:damage\":999}}]}}}}'
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-ItemCount 400 $y $itemNbtZ "minecraft:iron_pickaxe") 0 "ignoreDurability moves plain pickaxes despite template damage"
    Assert-Equal (Get-ItemCount 405 $y $itemNbtZ "minecraft:iron_pickaxe") 4 "ignoreDurability target has all pickaxes"

    # Slot masks are 1-based: source slot 2 (index 2) and destination slot 3 (index 3).
    Set-ItemRow $y $itemSlotZ
    Invoke-CtlJson container 400 $y $itemSlotZ minecraft:stone 3 | Out-Null
    Invoke-CtlJson command "item replace block 400 $y $itemSlotZ container.2 with minecraft:dirt 5" | Out-Null
    Merge-Block 401 $y $itemSlotZ '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",slots:\"3\"}}}'
    Merge-Block 404 $y $itemSlotZ '{face_east:{item:{enabled:1b,mode:\"INSERT\",slots:\"4\"}}}'
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-ItemCount 400 $y $itemSlotZ "minecraft:stone") 3 "slot mask leaves source slot 0"
    Assert-Equal (Get-ItemCount 400 $y $itemSlotZ "minecraft:dirt") 0 "slot mask moves source slot 2"
    Assert-Equal (Get-ItemCount 405 $y $itemSlotZ "minecraft:dirt") 5 "slot mask target received dirt"
    Assert-Equal (Get-ItemCount 405 $y $itemSlotZ "minecraft:stone") 0 "slot mask target received no stone"
    $targetSlots = (Invoke-CtlJson container 405 $y $itemSlotZ).slots
    Assert-Equal $targetSlots[3].item "minecraft:dirt" "destination slot mask placed dirt in slot 3"

    # Keep limits: keepHere=15 on source and combined keepAmount=12 on destination.
    Set-ItemRow $y $itemKeepZ
    Invoke-CtlJson container 400 $y $itemKeepZ minecraft:stone 10 | Out-Null
    Invoke-CtlJson command "item replace block 400 $y $itemKeepZ container.1 with minecraft:stone 10" | Out-Null
    Invoke-CtlJson container 405 $y $itemKeepZ minecraft:stone 7 | Out-Null
    Merge-Block 401 $y $itemKeepZ '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",keepHere:15,keepAmount:12}}}'
    Merge-Block 404 $y $itemKeepZ '{face_east:{item:{enabled:1b,mode:\"INSERT\",keepAmount:20}}}'
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-StoneCount 400 $y $itemKeepZ) 15 "keepHere retains 15 in source"
    Assert-Equal (Get-StoneCount 405 $y $itemKeepZ) 12 "keepAmount fills destination to 12"
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-StoneCount 400 $y $itemKeepZ) 15 "keepHere remains stable"
    Assert-Equal (Get-StoneCount 405 $y $itemKeepZ) 12 "keepAmount remains stable"

    # Distribution: nearest fills the first target; round robin alternates between targets.
    foreach ($mode in @(
        @{ Z = $distNearestZ; Dist = "NEAREST"; Name = "nearest" },
        @{ Z = $distRoundRobinZ; Dist = "ROUND_ROBIN"; Name = "round robin" }
    )) {
        Set-BranchRow $mode.Z
        Invoke-CtlJson container 401 $y $mode.Z minecraft:stone 4 | Out-Null
        $merge = '{face_west:{item:{enabled:1b,mode:\"EXTRACT\",dist:\"' + $mode.Dist + '\",maxAmount:1}},face_east:{item:{enabled:1b,mode:\"INSERT\"}},face_south:{item:{enabled:1b,mode:\"INSERT\"}}}'
        Merge-Block 402 $y $mode.Z $merge
        Invoke-CtlJson wait 140 | Out-Null
        Assert-Equal (Get-StoneCount 401 $y $mode.Z) 0 "$($mode.Name) moves all 4 stone from source"
        if ($mode.Dist -eq "NEAREST") {
            Assert-Equal (Get-StoneCount 403 $y $mode.Z) 0 "nearest does not use the farther target"
            Assert-Equal (Get-StoneCount 402 $y ($mode.Z + 1)) 4 "nearest fills the first target"
        } else {
            Assert-Equal (Get-StoneCount 403 $y $mode.Z) 2 "round robin alternates to the second target"
            Assert-Equal (Get-StoneCount 402 $y ($mode.Z + 1)) 2 "round robin alternates to the first target"
        }
    }

    # Fluid: full water cauldron -> fluid cable -> empty cauldron.
    Set-Block 400 $y $fluidZ "minecraft:water_cauldron[level=3]"
    Set-Block 401 $y $fluidZ "infinity_nexus_cables:cable_fluid_t1"
    Set-Block 402 $y $fluidZ "minecraft:cauldron"
    Invoke-CtlJson command 'data merge block 401 120 304 {face_west:{fluid:{enabled:1b,mode:\"EXTRACT\"}}}' | Out-Null
    Invoke-CtlJson wait 100 | Out-Null
    Assert-Equal (Get-BlockState 400 $y $fluidZ) "minecraft:cauldron" "fluid source cauldron emptied"
    Assert-Equal (Get-BlockState 402 $y $fluidZ) "minecraft:water_cauldron[level=3]" "fluid target cauldron filled"

    # Redstone: redstone block -> redstone cable -> lamp, then remove source.
    Set-Block 400 $y $redstoneZ "minecraft:redstone_block"
    Set-Block 401 $y $redstoneZ "infinity_nexus_cables:cable_redstone_t1"
    Set-Block 402 $y $redstoneZ "minecraft:redstone_lamp"
    Invoke-CtlJson command 'data merge block 401 120 308 {face_west:{redstone:{enabled:1b,mode:\"EXTRACT\"}}}' | Out-Null
    Invoke-CtlJson wait 100 | Out-Null
    if ((Get-BlockState 401 $y $redstoneZ) -notmatch "power=15") {
        throw "FAIL: redstone cable powered (got '$(Get-BlockState 401 $y $redstoneZ)')"
    }
    Write-Host "PASS: redstone cable powered"
    Assert-Equal (Get-BlockState 402 $y $redstoneZ) "minecraft:redstone_lamp[lit=true]" "redstone lamp lit"
    Set-Block 400 $y $redstoneZ "minecraft:air"
    Invoke-CtlJson wait 100 | Out-Null
    if ((Get-BlockState 401 $y $redstoneZ) -notmatch "power=0") {
        throw "FAIL: redstone cable unpowered (got '$(Get-BlockState 401 $y $redstoneZ)')"
    }
    Write-Host "PASS: redstone cable unpowered"
    Assert-Equal (Get-BlockState 402 $y $redstoneZ) "minecraft:redstone_lamp[lit=false]" "redstone lamp off"

    # Entity: air target with forced cable connections; pig moves from block 400 to block 403.
    Clear-Row 398 405 ($y - 1) $entityZ
    Clear-Row 399 405 $y $entityZ
    Invoke-CtlJson command 'kill @e[type=minecraft:pig,x=395,y=115,z=360,dx=20,dy=15,dz=10]' | Out-Null
    for ($x = 399; $x -le 404; $x++) {
        Set-Block $x ($y - 1) $entityZ "minecraft:stone"
    }
    Set-Block 401 $y $entityZ "infinity_nexus_cables:cable_entity_t1"
    Set-Block 402 $y $entityZ "infinity_nexus_cables:cable_entity_t1"
    Invoke-CtlJson command "tp @s 399.5 $y $($entityZ + 0.5)" | Out-Null
    Merge-Block 401 $y $entityZ '{forced_connections:16,face_west:{entity:{enabled:1b,mode:\"EXTRACT\",maxAmount:1}}}'
    Merge-Block 402 $y $entityZ '{forced_connections:32,face_east:{entity:{enabled:1b,mode:\"INSERT\"}}}'
    Invoke-CtlJson command "summon minecraft:pig 400.5 $y $($entityZ + 0.5) {NoGravity:1b,NoAI:1b}" | Out-Null
    Invoke-CtlJson wait 140 | Out-Null
    Assert-Equal (Get-PigCountAt 400 $y $entityZ) 0 "entity source block empty"
    Assert-Equal (Get-PigCountAt 403 $y $entityZ) 1 "entity cable moved pig to target block"
}
finally {
    try {
        foreach ($z in $itemRows) {
            Clear-Row 400 405 $y $z
        }
        Set-Block 402 $y ($distNearestZ + 1) "minecraft:air"
        Set-Block 402 $y ($distRoundRobinZ + 1) "minecraft:air"
        Clear-Row 398 405 ($y - 1) $entityZ
        Invoke-CtlJson command 'kill @e[type=minecraft:pig,x=395,y=115,z=360,dx=20,dy=15,dz=10]' | Out-Null
    } catch {
    }
    if ($launched) {
        & $Ctl quit 2>&1 | Out-Null
    }
}
