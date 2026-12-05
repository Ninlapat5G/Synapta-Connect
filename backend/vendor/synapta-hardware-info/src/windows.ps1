[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$ProgressPreference = 'SilentlyContinue'
$ErrorActionPreference = 'SilentlyContinue'

$drivers = @{}
Get-CimInstance Win32_PnPSignedDriver -Filter "DeviceClass='PROCESSOR' OR DeviceClass='DISPLAY' OR DeviceClass='DISKDRIVE'" | ForEach-Object {
    if ($_.DeviceID) { $drivers[$_.DeviceID] = $_ }
}
function Format-Driver($driver) {
    if ($null -eq $driver) { return $null }
    return @{
        name = $driver.InfName
        version = $driver.DriverVersion
        provider = $driver.DriverProviderName
        signed = $driver.IsSigned
    }
}

$processorDriver = $drivers.Values | Where-Object DeviceClass -eq 'PROCESSOR' | Select-Object -First 1
$processors = @(Get-CimInstance Win32_Processor | ForEach-Object {
    @{
        name = $_.Name
        cores = $_.NumberOfCores
        threads = $_.NumberOfLogicalProcessors
        driver = Format-Driver $processorDriver
    }
})
$modules = @(Get-CimInstance Win32_PhysicalMemory | ForEach-Object {
    @{
        slot = $_.DeviceLocator
        capacity_bytes = $_.Capacity
        speed_mts = if ($_.ConfiguredClockSpeed -gt 0) { $_.ConfiguredClockSpeed } elseif ($_.Speed -gt 0) { $_.Speed } else { $null }
        memory_type = switch ($_.SMBIOSMemoryType) {
            24 { 'DDR3' } 26 { 'DDR4' } 27 { 'LPDDR' } 28 { 'LPDDR2' }
            29 { 'LPDDR3' } 30 { 'LPDDR4' } 34 { 'DDR5' } 35 { 'LPDDR5' }
            default { $null }
        }
    }
})
$buses = @{ 1='SCSI'; 2='ATAPI'; 3='ATA'; 6='Fibre Channel'; 7='USB'; 8='RAID'; 9='iSCSI'; 10='SAS'; 11='SATA'; 12='SD'; 13='MMC'; 14='Virtual'; 15='File Backed Virtual'; 16='Storage Spaces'; 17='NVMe'; 18='SCM'; 19='UFS' }
$transport = @{}
Get-CimInstance -Namespace 'root/Microsoft/Windows/Storage' -ClassName MSFT_Disk | ForEach-Object {
    if ($buses.ContainsKey([int]$_.BusType)) { $transport[[int]$_.Number] = $buses[[int]$_.BusType] }
}
$disks = @(Get-CimInstance Win32_DiskDrive | ForEach-Object {
    $id = $_.PNPDeviceID
    @{
        name = $_.Model
        bytes = $_.Size
        transport = if ($transport.ContainsKey([int]$_.Index)) { $transport[[int]$_.Index] } else { $_.InterfaceType }
        removable = if ($_.Capabilities) { $_.Capabilities -contains 7 } else { $null }
        driver = if ($id) { Format-Driver $drivers[$id] } else { $null }
    }
})
$gpus = @(Get-CimInstance Win32_VideoController | ForEach-Object {
    $id = $_.PNPDeviceID
    $vendor = $null
    $device = $null
    if ($id -match 'VEN_([a-fA-F0-9]{4})&DEV_([a-fA-F0-9]{4})') {
        $vendor = [Convert]::ToInt32($Matches[1], 16)
        $device = [Convert]::ToInt32($Matches[2], 16)
    }
    $driver = if ($id) { Format-Driver $drivers[$id] } else { $null }
    if (!$driver -and $_.DriverVersion) {
        $driver = @{ name = $null; version = $_.DriverVersion; provider = $_.AdapterCompatibility; signed = $null }
    }
    @{
        name = $_.Name
        vendor_id = $vendor
        device_id = $device
        dedicated_bytes = $null
        shared_bytes = $null
        software = $null
        driver = $driver
    }
})

@{ processors=$processors; memory_modules=$modules; physical_disks=$disks; gpus=$gpus } | ConvertTo-Json -Compress -Depth 5
