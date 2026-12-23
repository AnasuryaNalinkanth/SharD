#!/bin/bash
# Try the packaged Mac app like a person would: install it from the disk
# image, open it, use the menus, quit it. For GitHub's Mac runners (it
# installs into /Applications and uses the real data folder), so it refuses
# to run anywhere else.
#   installer/macos/smoke-test.sh dist/SharD-macOS.dmg <folder for screenshots>
set -uo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "Only for GitHub's runners"; exit 2; }
dmg=$1 shots=$2
data="$HOME/Library/Application Support/SharD"
agent="$HOME/Library/LaunchAgents/io.github.anasuryanalinkanth.shard.plist"
bin=/Applications/SharD.app/Contents/MacOS/SharD
mkdir -p "$shots"
failed=0
ok() { echo "ok    $1"; }
bad() { echo "FAIL  $1"; failed=1; }
check() { local what=$1; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }
# until <seconds> <command...>
until_ok() { local n=$(($1 * 5)); shift; for _ in $(seq $n); do "$@" && return 0; sleep 0.2; done; return 1; }
shot() { screencapture -x "$shots/$1.png" || true; }
window_pid() { pgrep -f "$bin --window"; }
app_pid() { pgrep -x SharD | grep -vx "$(window_pid || echo none)"; }
has_window() { window_pid > /dev/null; }
no_window() { ! has_window; }
gone() { ! pgrep -x SharD > /dev/null; }
serving() { curl -fs -o /dev/null http://127.0.0.1:53134/; [ $? -ne 7 ]; }
keys() { osascript -e "tell application \"System Events\" to keystroke \"$1\" using command down"; }
front() { osascript -e 'tell application "System Events" to get name of first process whose frontmost is true'; }
is_front() { [ "$(front)" = SharD ]; }

echo "== $(sw_vers -productVersion) $(uname -m)"
mnt=$(mktemp -d)
hdiutil attach "$dmg" -nobrowse -readonly -mountpoint "$mnt" > /dev/null
ditto "$mnt/SharD.app" /Applications/SharD.app
check "the disk image links to Applications" test -L "$mnt/Applications"
hdiutil detach "$mnt" > /dev/null
check "signature" codesign --verify --deep --strict /Applications/SharD.app
check "both chips" test "$(lipo -archs "$bin" | wc -w | tr -d ' ')" = 2

# YouTube tools: this chip's builds download, verify and start
"$bin" --get-media-tools || bad "getting the media tools"
for t in "yt-dlp --version" "ffmpeg -version" "ffprobe -version" "deno --version"; do
  check "$t" sh -c "\"$data/tools/${t%% *}\" ${t##* } | head -1"
done

# a signed-in profile with a few files
id=100000000000000001
mkdir -p "$data/users/$id"
echo "{\"user_id\": \"$id\"}" > "$data/session.json"
echo "{\"id\": \"$id\", \"username\": \"mac\", \"display_name\": \"Mac Test\"}" > "$data/users/$id/profile.json"
media=$(mktemp -d)
"$data/tools/ffmpeg" -v error -f lavfi -i testsrc=size=1280x720:rate=30 -f lavfi -i sine=440 -t 8 -c:v libx264 -pix_fmt yuv420p -c:a aac "$media/Clip.mp4"
"$data/tools/ffmpeg" -v error -f lavfi -i sine=330 -t 20 -c:a libmp3lame -metadata title=Tone -metadata artist=Band -metadata album=Record "$media/Tone.mp3"
cp installer/macos/icon.png "$media/Picture.png"
echo "hello from a Mac" > "$media/Notes.txt"
"$bin" --headless > "$media/url" 2> "$media/log" &
until_ok 20 grep -q Open: "$media/url"
url=$(sed -n 's/^Open: //p' "$media/url")
base=${url%%/\?*} token=${url##*t=}
for f in Clip.mp4 Tone.mp3 Picture.png Notes.txt; do
  curl -fsS -o /dev/null -H "X-SharD-Token: $token" --data-binary "@$media/$f" "$base/api/files?name=$f" || bad "upload $f"
done
until_ok 20 sh -c "[ \$(curl -s -H 'X-SharD-Token: $token' $base/api/files | grep -o '\"sha256\"' | wc -l) -ge 4 ]"
check "files stored" test $? = 0
curl -s -H "X-SharD-Token: $token" "$base/api/storage/usage" | head -c 600; echo
kill %1; wait 2> /dev/null

# first start
open /Applications/SharD.app
check "the server starts" until_ok 20 serving
check "the window opens" until_ok 10 has_window
check "Open at login is on" plutil -lint "$agent"
sleep 6
check "SharD is in front (now: $(front))" is_front
shot 1-window
main=$(app_pid) win=$(window_pid)
echo "menu bar app $main, window $win"

# opening it again uses the running copy
open /Applications/SharD.app
"$bin"; check "a second start hands over" test $? = 0
sleep 2
check "still one app and one window" test "$(pgrep -x SharD | wc -l | tr -d ' ')" = 2

# Cmd+W closes the window, SharD stays in the menu bar
osascript -e 'tell application "System Events" to get name of every menu bar item of menu bar 1 of (first process whose frontmost is true)'
keys w
check "Cmd+W closes the window" until_ok 10 no_window
check "SharD keeps running" kill -0 "$main"
sleep 2
ps -o rss=,command= -p "$main"
shot 2-menu-bar

# opened from Finder again
open /Applications/SharD.app
check "it opens again" until_ok 10 has_window
sleep 4
check "in front again (now: $(front))" is_front
check "same SharD" test "$(app_pid)" = "$main"

# Cmd+Q ends all of it
keys q
check "Cmd+Q quits SharD" until_ok 15 gone

# what macOS does at login
launchctl bootstrap "gui/$(id -u)" "$agent"
check "login starts it" until_ok 20 serving
sleep 3
check "login opens no window" no_window
open /Applications/SharD.app
check "then opening shows the window" until_ok 10 has_window
sleep 3
shot 3-after-login
kill "$(window_pid)"
check "the window ending leaves SharD running" until_ok 5 no_window
launchctl bootout "gui/$(id -u)/io.github.anasuryanalinkanth.shard"
check "logout ends it" until_ok 10 gone

echo "== log"; tail -40 "$data/logs/shard.log"
ls "$HOME/Library/Logs/DiagnosticReports" 2> /dev/null | grep -i shard && bad "crash reports"
exit $failed
