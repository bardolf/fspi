#!/usr/bin/env bash
# Waybar module: Audio status (volume + mic + BT device name + battery)
#
# Detects connected Bluetooth audio devices from a known list.
# Shows device short name and battery (if available).
# Supports scroll-to-change-volume via on-scroll-up/down in waybar config.
#
# Uses Nerd Font icons (https://www.nerdfonts.com/cheat-sheet)

# ============================================
# Known Bluetooth audio devices
# Format: MAC:SHORT_NAME
# ============================================
KNOWN_DEVICES=(
    "84:AC:60:94:72:9F:APW"
    "08:DF:1F:4A:91:6A:BOSE"
    "A0:90:B5:F1:7D:A6:REDMI"
    "88:92:CC:84:CC:1C:JBL"
)

# ============================================
# Known USB audio devices (wired mode of BT headphones)
# Format: VID:PID:SHORT_NAME (from lsusb)
# No battery over USB: the REDMI HID interface only carries media keys,
# no battery usage, so the kernel creates no power_supply for it.
# ============================================
KNOWN_USB_DEVICES=(
    "2717:50f0:REDMI"
)

# ============================================
# Handle volume change (called with argument)
# ============================================
if [[ "$1" == "up" ]]; then
    wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+
    exit 0
elif [[ "$1" == "down" ]]; then
    wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-
    exit 0
fi

# ============================================
# Get output volume (sink)
# ============================================
get_output_volume() {
    local vol_raw
    vol_raw=$(wpctl get-volume @DEFAULT_AUDIO_SINK@ 2>/dev/null)

    if echo "$vol_raw" | grep -q "\[MUTED\]"; then
        echo "muted"
        return
    fi

    echo "$vol_raw" | awk '{printf "%.0f", $2 * 100}'
}

# ============================================
# Get input volume (source/mic)
# @DEFAULT_AUDIO_SOURCE@ can incorrectly resolve to a sink
# when a BT speaker (sink-only) is connected. Instead, find
# the actual source from wpctl status. Prefer the default
# source (marked with *), fall back to the first one listed.
# ============================================
get_input_volume() {
    local sources_block source_id
    sources_block=$(wpctl status 2>/dev/null | awk '/Audio/,/Video/' | awk '/Sources:/,/Filters:/' | grep -v 'Sources:\|Filters:')

    # Prefer default source (line with *)
    source_id=$(echo "$sources_block" | grep '\*' | grep -oP '[0-9]+\.' | head -1 | tr -d '.')

    # Fall back to first source listed
    if [[ -z "$source_id" ]]; then
        source_id=$(echo "$sources_block" | grep -oP '[0-9]+\.' | head -1 | tr -d '.')
    fi

    if [[ -z "$source_id" ]]; then
        echo ""
        return
    fi

    local vol_raw
    vol_raw=$(wpctl get-volume "$source_id" 2>/dev/null)

    if echo "$vol_raw" | grep -q "\[MUTED\]"; then
        echo "muted"
        return
    fi

    echo "$vol_raw" | awk '{printf "%.0f", $2 * 100}'
}

# ============================================
# D-Bus helper: get a single property from org.bluez
# Usage: dbus_bt_get <dbus_object_path> <interface> <property>
# ============================================
dbus_bt_get() {
    local path="$1" iface="$2" prop="$3"
    dbus-send --system --dest=org.bluez --print-reply "$path" \
        org.freedesktop.DBus.Properties.Get \
        string:"$iface" string:"$prop" 2>/dev/null
}

# ============================================
# Find connected BT audio device from known list
# Returns: SHORT_NAME|FULL_NAME|BATTERY (battery empty if not available)
# ============================================
get_bt_device() {
    for entry in "${KNOWN_DEVICES[@]}"; do
        local mac short_name dev_path
        # MAC has 5 colons (6 parts), short_name is after the 6th colon
        mac=$(echo "$entry" | cut -d: -f1-6)
        short_name=$(echo "$entry" | cut -d: -f7)
        dev_path="/org/bluez/hci0/dev_${mac//:/_}"

        # Check connection via D-Bus
        if dbus_bt_get "$dev_path" "org.bluez.Device1" "Connected" | grep -q "boolean true"; then
            local battery full_name
            full_name=$(dbus_bt_get "$dev_path" "org.bluez.Device1" "Name" \
                | grep 'variant' | sed 's/.*string "\(.*\)"/\1/')
            battery=$(dbus_bt_get "$dev_path" "org.bluez.Battery1" "Percentage" \
                | grep 'variant' | awk '{print $NF}')
            echo "${short_name}|${full_name}|${battery}"
            return
        fi
    done
    echo ""
}

# ============================================
# Find connected USB audio device from known list
# Returns: SHORT_NAME|FULL_NAME
# ============================================
get_usb_device() {
    local entry vid pid short_name dev
    for entry in "${KNOWN_USB_DEVICES[@]}"; do
        IFS=: read -r vid pid short_name <<< "$entry"
        for dev in /sys/bus/usb/devices/*; do
            [[ -r "$dev/idVendor" ]] || continue
            if [[ "$(< "$dev/idVendor")" == "$vid" && "$(< "$dev/idProduct")" == "$pid" ]]; then
                echo "${short_name}|$(cat "$dev/product" 2>/dev/null)"
                return
            fi
        done
    done
    echo ""
}

# ============================================
# Build output
# ============================================

out_vol=$(get_output_volume)
in_vol=$(get_input_volume)
bt_result=$(get_bt_device)

bt_name=""
bt_full_name=""
battery=""
if [[ -n "$bt_result" ]]; then
    bt_name=$(echo "$bt_result" | cut -d'|' -f1)
    bt_full_name=$(echo "$bt_result" | cut -d'|' -f2)
    battery=$(echo "$bt_result" | cut -d'|' -f3)
fi

usb_name=""
usb_full_name=""
if [[ -z "$bt_result" ]]; then
    usb_result=$(get_usb_device)
    if [[ -n "$usb_result" ]]; then
        usb_name=$(echo "$usb_result" | cut -d'|' -f1)
        usb_full_name=$(echo "$usb_result" | cut -d'|' -f2)
    fi
fi

# Volume icons - Nerd Font
# 󰕾 = volume high, 󰖀 = volume low, 󰝟 = muted
if [[ "$out_vol" == "muted" ]]; then
    out_text="<span size=\"x-large\">󰝟</span>"
else
    if [[ "$out_vol" -lt 30 ]]; then
        out_icon="󰕿"
    elif [[ "$out_vol" -lt 70 ]]; then
        out_icon="󰖀"
    else
        out_icon="󰕾"
    fi
    out_text="${out_icon} ${out_vol}%"
fi

# Mic icons - Nerd Font
# 󰍬 = mic, 󰍭 = mic muted
# No microphone = empty in_vol: leave the mic part out instead of a bare "%"
in_text=""
if [[ "$in_vol" == "muted" ]]; then
    in_text="<span size=\"x-large\">󰍭</span>"
elif [[ -n "$in_vol" ]]; then
    in_text="󰍬 ${in_vol}%"
fi

# Battery icons (Nerd Font)
# 󰁺󰁻󰁼󰁽󰁾󰁿󰂀󰂁󰂂󰁹 = battery levels 10-100%
bat_text=""
if [[ -n "$battery" ]]; then
    if [[ "$battery" -lt 10 ]]; then
        bat_icon="󰂎"
    elif [[ "$battery" -lt 20 ]]; then
        bat_icon="󰁺"
    elif [[ "$battery" -lt 30 ]]; then
        bat_icon="󰁻"
    elif [[ "$battery" -lt 40 ]]; then
        bat_icon="󰁼"
    elif [[ "$battery" -lt 50 ]]; then
        bat_icon="󰁽"
    elif [[ "$battery" -lt 60 ]]; then
        bat_icon="󰁾"
    elif [[ "$battery" -lt 70 ]]; then
        bat_icon="󰁿"
    elif [[ "$battery" -lt 80 ]]; then
        bat_icon="󰂀"
    elif [[ "$battery" -lt 90 ]]; then
        bat_icon="󰂁"
    else
        bat_icon="󰁹"
    fi
    bat_text="${bat_icon} ${battery}%"
fi

# BT device name + bluetooth icon
bt_text=""
if [[ -n "$bt_name" ]]; then
    bt_text="󰂯 ${bt_name}"
elif [[ -n "$usb_name" ]]; then
    bt_text="󰕓 ${usb_name}"
fi

# Combine output: volume | mic | [BT name] [battery]
parts=("${out_text}")
if [[ -n "$in_text" ]]; then
    parts+=("${in_text}")
fi
if [[ -n "$bt_text" ]]; then
    parts+=("${bt_text}")
fi
if [[ -n "$bat_text" ]]; then
    parts+=("${bat_text}")
fi
bar_text="${parts[*]}"

# Build tooltip
tooltip_parts=()

# Output volume
if [[ "$out_vol" == "muted" ]]; then
  tooltip_parts+=("Output: Muted")
else
  tooltip_parts+=("Output Volume: ${out_vol}%")
fi

# Input volume
if [[ -z "$in_vol" ]]; then
  tooltip_parts+=("Input: No microphone")
elif [[ "$in_vol" == "muted" ]]; then
  tooltip_parts+=("Input: Muted")
else
  tooltip_parts+=("Input Volume (Mic): ${in_vol}%")
fi

# Bluetooth device (use full name)
if [[ -n "$bt_name" ]]; then
  if [[ -n "$bt_full_name" ]]; then
    tooltip_parts+=("Bluetooth: ${bt_full_name}")
  else
    tooltip_parts+=("Bluetooth: ${bt_name}")
  fi
elif [[ -n "$usb_name" ]]; then
  tooltip_parts+=("USB: ${usb_full_name:-$usb_name}")
  tooltip_parts+=("Battery: not reported over USB")
fi

# Battery
if [[ -n "$battery" ]]; then
  tooltip_parts+=("Battery: ${battery}%")
fi

# Join tooltip parts with newlines
tooltip=$(printf "%s\n" "${tooltip_parts[@]}")

# Output JSON (compact single-line with -c)
jq -nc \
  --arg text "$bar_text" \
  --arg tooltip "$tooltip" \
  '{text: $text, tooltip: $tooltip}'
