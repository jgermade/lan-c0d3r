# A single read-only sample, with no machine-specific paths supplied by the UI.
export LC_ALL=C
case "$(uname -s)" in
Linux)
    awk '/^MemTotal:/ {t=$2} /^MemAvailable:/ {a=$2; seen=1}
         END {if (t && seen) printf "memory %.0f\n", 100*(t-a)/t}' /proc/meminfo
    cpu() { awk '/^cpu / {printf "%.0f %.0f\n", $2+$3+$4+$5+$6+$7+$8+$9, $5+$6; exit}' /proc/stat; }
    before=$(cpu)
    sleep 1
    cpu | awk -v before="$before" '{split(before,b); d=$1-b[1]; if (d>0) printf "cpu %.0f\n", 100*(1-($2-b[2])/d)}'
    {
        for file in /sys/class/drm/card*/device/gpu_busy_percent; do
            if [ -r "$file" ]; then cat "$file"; fi
        done
        if command -v nvidia-smi >/dev/null; then
            nvidia-smi --query-gpu=utilization.gpu --format=csv,noheader,nounits
        fi
    } | awk '/^[0-9]+$/ && $1<=100 {if (!seen || $1>max) max=$1; seen=1} END {if (seen) print "gpu", max}'
    ;;
Darwin)
    top -l 2 -s 1 -n 0 | awk '/^CPU usage:/ {idle=$(NF-1); sub(/%$/, "", idle)}
        END {if (idle ~ /^[0-9.]+$/) printf "cpu %.0f\n", 100-idle}'
    vm_stat | awk -v total="$(sysctl -n hw.memsize)" '/page size of/ {size=$(NF-1)}
        /^(Pages active|Pages wired down|Pages occupied by compressor):/ {pages+=$NF}
        END {if (pages && total && size) printf "memory %.0f\n", 100*pages*size/total}'
    ioreg -r -c IOAccelerator -d 1 | awk -F '"Device Utilization %"=' 'NF>1 {print "gpu", $2+0; exit}'
    ;;
esac
df -Pk / | awk 'NR==2 && $5 ~ /^[0-9]+%$/ {sub(/%$/, "", $5); print "disk", $5}'
