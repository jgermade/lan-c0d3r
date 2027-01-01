$ErrorActionPreference = 'SilentlyContinue'
$cpu = Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter "Name='_Total'"
if ($null -ne $cpu.PercentProcessorTime) { "cpu $($cpu.PercentProcessorTime)" }
$os = Get-CimInstance Win32_OperatingSystem
if ($os.TotalVisibleMemorySize) { "memory $([math]::Round(100*(1-$os.FreePhysicalMemory/$os.TotalVisibleMemorySize)))" }
$disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$env:SystemDrive'"
if ($disk.Size) { "disk $([math]::Round(100*(1-$disk.FreeSpace/$disk.Size)))" }
$gpu = Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine | Measure-Object UtilizationPercentage -Maximum
if ($gpu.Count) { "gpu $($gpu.Maximum)" }
