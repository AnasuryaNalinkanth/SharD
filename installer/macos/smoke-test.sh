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
"$bin" --get-media-tools; got=$?
grab() { gh release download -R "$1" -p "$2" -O "$3"; }
arch=$([ "$(uname -m)" = arm64 ] && echo arm || echo intel)
for t in "yt-dlp --version" "ffmpeg -version" "ffprobe -version" "deno --version"; do
  # these runners share internet addresses, so GitHub sometimes answers 403 (its hourly limit)
  if [ ! -e "$data/tools/${t%% *}" ] && grep -q "GitHub answered 403" "$data/logs/shard.log"; then
    echo "skip  SharD's own download of ${t%% *}: GitHub's hourly limit for this runner's address"
    mkdir -p "$data/tools"
    # the same files with the workflow's token, so the rest is still tried
    case ${t%% *} in
      yt-dlp) grab yt-dlp/yt-dlp yt-dlp_macos "$data/tools/yt-dlp" ;;
      ffmpeg) grab jellyfin/jellyfin-ffmpeg "*_portable_$([ $arch = arm ] && echo macarm64 || echo mac64)-gpl.tar.xz" "$TMPDIR/ff.tar.xz" && tar -xf "$TMPDIR/ff.tar.xz" -C "$data/tools" ffmpeg ffprobe ;;
      deno) grab denoland/deno "deno-$([ $arch = arm ] && echo aarch64 || echo x86_64)-apple-darwin.zip" "$TMPDIR/deno.zip" && unzip -oq "$TMPDIR/deno.zip" -d "$data/tools" ;;
    esac
    chmod +x "$data/tools/"*
  fi
  if [ -e "$data/tools/${t%% *}" ]; then
    check "$t" sh -c '"$1" "$2" > /dev/null' sh "$data/tools/${t%% *}" "${t##* }"
    # GitHub has no Macs as old as SharD supports, so ask the program itself
    oldest=$(vtool -arch "$(uname -m)" -show-build "$data/tools/${t%% *}" | awk '$1 == "minos" || $1 == "version" {print $2; exit}')
    supported=$(plutil -extract LSMinimumSystemVersion raw /Applications/SharD.app/Contents/Info.plist)
    check "${t%% *} is made for macOS $oldest, SharD for $supported" test "$(printf '%s\n' "$oldest" "$supported" | sort -V | tail -1)" = "$supported"
  else
    bad "$t is missing"
  fi
done
[ $got = 0 ] || grep -q "GitHub answered 403" "$data/logs/shard.log" || bad "getting the media tools"

# The whole setup, from the first start to a connected bot, against a stand-in
# for Discord. Controls are found by their names, so the layout can change.
ui=$(mktemp -d)/ui
swiftc -O -o "$ui" installer/macos/ui.swift || bad "compiling ui.swift"
does() { "$ui" "$(window_pid)" "$1" "$2"; }
press() { if until_ok 6 does press "$1"; then ok "press $1"; else bad "press $1"; look; fi; sleep 1; }
# what was on the screen when something is missing
look() { echo "in front: $(front)"; "$ui" "$(window_pid)" list | grep -E "AXStaticText|AXButton|AXPopUpButton|AXMenuButton|AXMenuItem|AXTextField"; }
sees() {
  if until_ok 6 does sees "$1"; then ok "it says: $1"; else bad "it says: $1"; look; fi
}
paste_into() { # with Cmd+V, like a person
  printf %s "$2" | pbcopy
  open /Applications/SharD.app; until_ok 10 is_front
  check "focus $1" until_ok 6 does focus "$1"
  echo "      pasting, in front: $(front)"
  keys v; sleep 1
}
discord=http://127.0.0.1:9911
callback=http://127.0.0.1:53134/auth/callback
node installer/try/fake-discord.cjs 9911 &
fake=$!
echo nothing | pbcopy
open --env SHARD_DISCORD_API=$discord/api/v10 /Applications/SharD.app
until_ok 20 has_window; sleep 6
"$ui" "$(window_pid)" list > /dev/null # the first look only wakes WebKit's accessibility tree
sleep 2
sees "Welcome to SharD"
shot 0-1-discord-application
press "Copy redirect address"
check "Copy fills the clipboard (now: $(pbpaste))" test "$(pbpaste)" = "$callback"
paste_into "Discord application ID" 123456789012345678
press Save
shot 0-2-sign-in
press "Sign in with Discord"
visited() { sqlite3 "file:$HOME/Library/Safari/History.db?mode=ro" 'select url from history_items' 2> /dev/null | grep -F "discord.com" | grep -F "http%3A%2F%2F127.0.0.1%3A53134%2Fauth%2Fcallback"; }
has_visited() { [ -n "$(visited)" ]; }
check "the browser gets the whole sign-in address" until_ok 30 has_visited
state=$(visited | grep -oE 'state(=|%3D)[A-Za-z0-9_-]+' | head -1 | sed -E 's/state(=|%3D)//')
open /Applications/SharD.app; until_ok 10 is_front; sleep 1
shot 0-3-waiting-for-discord
curl -s "$callback?code=c&state=$state" | grep -q "connect your storage"
check "the browser tab says there is one more step" test $? = 0
sees "connect your storage"
shot 0-4-make-a-server
press "I have a server"
shot 0-5-bot-token
paste_into "Bot token" GOOD.token-for-the-walkthrough-000
sees "Discord opens in your browser"
shot 0-6-add-the-bot
press "Add the bot to my server"
open /Applications/SharD.app; until_ok 10 is_front; sleep 1
shot 0-7-waiting-for-the-bot
curl -s -X POST $discord/__join > /dev/null
sees "Save your recovery key"
shot 0-8-recovery-key
press "Show my recovery key"
press "I saved it, open SharD"
sees "New uploads go to Discord"
shot 0-9-ready
# QuickSharDs is switched off for now
press Sharing
sees "Open a share link"
check "QuickSharDs stays hidden" sh -c '! "$1" "$2" list | grep -qiE "QuickSharDs|Receive files"' sh "$ui" "$(window_pid)"
shot 0-9a-sharing
# everything chosen during setup can be changed in Settings
press "Account menu"; press Settings
press "Use this Mac instead"
press "Use Discord again"
press "Change bot or server"
press "Use My SharD"
press "Change application"
paste_into "Discord application ID" 123456789012345679
press Save
sees "You stay signed in"
shot 0-10-settings
keys q; check "it quits" until_ok 15 gone
# the bot token is in the Keychain, and a new start reads it without asking
check "no bot token in SharD's files" sh -c '! grep -rqF token-for-the-walkthrough "$1"' sh "$data/users"
check "it is in the Keychain" grep -q '"keychain:' "$data"/users/*/config.json
kept=$(mktemp -d)
SHARD_DISCORD_API=$discord/api/v10 "$bin" --headless > "$kept/url" 2> "$kept/log" &
again=$!
until_ok 20 grep -q Open: "$kept/url"
url=$(sed -n 's/^Open: //p' "$kept/url")
storage=$(curl -s -H "X-SharD-Token: ${url##*t=}" "${url%%/\?*}/api/settings/storage")
check "a new start still has the bot" sh -c 'echo "$1" | grep -q "\"has_token\":true"' sh "$storage"
kill $again; wait $again 2> /dev/null
kill $fake; pkill -x Safari
rm -rf "$data/app.json" "$data/session.json" "$data/users"

# a signed-in profile with a few files
id=100000000000000001
mkdir -p "$data/users/$id"
echo "{\"user_id\": \"$id\"}" > "$data/session.json"
echo "{\"id\": \"$id\", \"username\": \"mac\", \"display_name\": \"Mac Test\"}" > "$data/users/$id/profile.json"
media=$(mktemp -d)
ffmpeg="$data/tools/ffmpeg"
if [ ! -x "$ffmpeg" ]; then # only for the test files: the workflow's token has a limit of its own
  ffmpeg="$media/ffmpeg"
  gh release download -R jellyfin/jellyfin-ffmpeg -p "*_portable_$([ "$(uname -m)" = arm64 ] && echo macarm64 || echo mac64)-gpl.tar.xz" -O "$media/ffmpeg.tar.xz"
  tar -xf "$media/ffmpeg.tar.xz" -C "$media" ffmpeg || exit 1
fi
"$ffmpeg" -v error -f lavfi -i testsrc=size=1280x720:rate=30 -f lavfi -i sine=440 -t 8 -c:v libx264 -pix_fmt yuv420p -c:a aac -metadata title=SECRETtitle -metadata creation_time=2023-05-06T07:08:09Z "$media/Clip.mp4"
"$ffmpeg" -v error -f lavfi -i sine=330 -t 20 -c:a libmp3lame -metadata title=Tone -metadata artist=Band -metadata album=Record "$media/Tone.mp3"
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
clip=$(curl -s -H "X-SharD-Token: $token" "$base/api/files" | python3 -c 'import json, sys; d = json.load(sys.stdin); print(next(f["id"] for f in (d["files"] if isinstance(d, dict) else d) if f["name"] == "Clip.mp4"))')
curl -fsS -H "X-SharD-Token: $token" -o "$media/stored.mp4" "$base/api/files/$clip/content" || bad "download Clip.mp4"
check "the video had metadata" grep -q SECRETtitle "$media/Clip.mp4"
check "the stored video has none" sh -c '! grep -q SECRETtitle "$1"' sh "$media/stored.mp4"
"$ffmpeg" -v error -i "$media/stored.mp4" -f null -; check "and still plays" test $? = 0
# smaller copies, with SharD's own FFmpeg: every format, and an HDR video like an iPhone's
if [ -x "$data/tools/ffmpeg" ]; then
  api() { curl -s -H "X-SharD-Token: $token" -H "Content-Type: application/json" "$@"; }
  shrinks() { api "$base/api/shrink" | python3 -c 'import json, sys; i = next(i for i in json.load(sys.stdin)["items"] if i["id"] == sys.argv[1]); i = {"source": i["source"] or {}, "smaller": i["smaller"] or {}, **{k: i[k] for k in ("state", "error")}}; print(eval(sys.argv[2], {}, i))' "$1" "$2"; }
  settled() { case $(shrinks "$1" state) in ready|done|failed) return 0 ;; *) return 1 ;; esac; }
  add() { api --data-binary "@$1" "$base/api/shrink/upload?name=$(basename "$1")" | python3 -c 'import json, sys; print(json.load(sys.stdin)["id"])'; }
  sdr=$(add "$media/Clip.mp4") hdr=$(add installer/try/hdr.mov)
  until_ok 30 settled "$sdr"; until_ok 30 settled "$hdr"
  echo "      graphics chip: $(api "$base/api/shrink/chip?codec=h264") $(api "$base/api/shrink/chip?codec=h265")"
  check "HDR is noticed" test "$(shrinks "$hdr" 'source.get("hdr")')" = True
  for try in "$sdr h264 true" "$sdr h264 false" "$sdr h265 true" "$sdr h265 false" "$sdr av1 false" "$hdr h264 false" "$hdr h264 true"; do
    read -r which codec gpu <<< "$try"
    # the plain one is larger than this, so it must be encoded; the HDR one is tiny and goes by quality
    limit=120000 ask=120000
    [ "$which" = "$hdr" ] && limit=400000 ask=null
    api -d "{\"ids\": [\"$which\"], \"wishes\": {\"limit\": $ask, \"codec\": \"$codec\", \"gpu\": $gpu}}" "$base/api/shrink/start" > /dev/null
    sleep 1; until_ok 120 settled "$which"
    echo "      $(shrinks "$which" '[state, error, smaller.get("bytes"), smaller.get("chip"), smaller.get("seconds")]')"
    check "shrink to $codec, chip $gpu, $([ "$which" = "$hdr" ] && echo HDR || echo plain)" test "$(shrinks "$which" "state == 'done' and 0 < smaller['bytes'] <= $limit")" = True
  done
  # as people use it: a longer video, calm and busy, for a size it can well have
  long=$(add installer/try/longer.mp4); until_ok 30 settled "$long"
  for try in "h264 true 60" "h264 true 35" "h265 true 60" "h265 true 35" "h264 false 35"; do
    read -r codec gpu share <<< "$try"
    limit=$(($(stat -f %z installer/try/longer.mp4) * share / 100))
    api -d "{\"ids\": [\"$long\"], \"wishes\": {\"limit\": $limit, \"codec\": \"$codec\", \"gpu\": $gpu}}" "$base/api/shrink/start" > /dev/null
    sleep 1; until_ok 120 settled "$long"
    echo "      $limit: $(shrinks "$long" '[state, error, smaller.get("bytes"), smaller.get("tries"), smaller.get("chip"), smaller.get("plan", {}).get("height")]')"
    check "a longer video fits at the first try, $codec, chip $gpu, $share%" test "$(shrinks "$long" "state == 'done' and smaller['bytes'] <= $limit and smaller['tries'] == 1")" = True
  done
  grep -E "Try [0-9]+ came|Encoding with|left out|FFmpeg stopped" "$media/log"
fi
# Imports, with the real yt-dlp, FFmpeg and Deno. YouTube turns GitHub's
# computers away, so a wrapper swaps the YouTube link for a description of a
# video served here, with picture and sound apart like YouTube's.
if [ -x "$data/tools/yt-dlp" ] && [ -x "$data/tools/ffmpeg" ]; then
  mkdir "$media/site"
  cp "$media/Picture.png" "$media/site"
  "$ffmpeg" -v error -i "$media/Clip.mp4" -map 0:v -c copy "$media/site/v.mp4" -map 0:a -c copy "$media/site/a.m4a" -map 0:a -c:a libopus "$media/site/a.webm"
  python3 - > "$data/tools/info.json" << 'INFO'
import json
at = "http://127.0.0.1:9922/"
print(json.dumps({
    "id": "dQw4w9WgXcQ", "title": "A long title " + "word " * 25 + "end", "uploader": "Band",
    "extractor": "youtube", "extractor_key": "Youtube", "webpage_url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
    "thumbnails": [{"url": at + "Picture.png", "id": "0"}],
    "formats": [
        {"format_id": "140", "url": at + "a.m4a", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128},
        {"format_id": "251", "url": at + "a.webm", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 130},
        {"format_id": "136", "url": at + "v.mp4", "ext": "mp4", "vcodec": "avc1.64001f", "acodec": "none", "width": 1280, "height": 720},
    ]}))
INFO
  python3 -m http.server 9922 --bind 127.0.0.1 --directory "$media/site" 2> /dev/null &
  site=$!
  mv "$data/tools/yt-dlp" "$data/tools/yt-dlp-real"
  cat > "$data/tools/yt-dlp" << 'WRAPPER'
#!/bin/bash
real="$(dirname "$0")/yt-dlp-real"
[ "$1" = --version ] && exec "$real" --version
exec "$real" "${@:1:$#-2}" --load-info-json "$(dirname "$0")/info.json" # without "-- link"
WRAPPER
  chmod +x "$data/tools/yt-dlp"
  api() { curl -s -H "X-SharD-Token: $token" -H "Content-Type: application/json" "$@"; }
  for want in video:720:mp4 audio:mp3:mp3 audio:opus:opus audio:m4a:m4a; do
    IFS=: read -r mode quality ext <<< "$want"
    api -d "{\"url\": \"https://youtu.be/dQw4w9WgXcQ\", \"mode\": \"$mode\", \"quality\": \"$quality\"}" "$base/api/import"; echo
    until_ok 60 sh -c "curl -s -H 'X-SharD-Token: $token' '$base/api/import' | python3 -c 'import json, sys; sys.exit(json.load(sys.stdin)[\"jobs\"][0][\"state\"] not in (\"done\", \"failed\"))'"
    until_ok 20 sh -c "curl -s -H 'X-SharD-Token: $token' '$base/api/files' | grep -q 'word end.$ext'"
    check "import $mode $quality" test $? = 0
  done
  api "$base/api/import"; echo
  grep "yt-dlp:" "$media/log" # its own messages
  kill $site
  mv "$data/tools/yt-dlp-real" "$data/tools/yt-dlp"; rm "$data/tools/info.json"
fi
curl -fsS -X PUT -H "X-SharD-Token: $token" -H "Content-Type: application/json" -d '{"setup": "local"}' "$base/api/settings/setup" || bad "keep files on this Mac"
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
check "in front again" until_ok 10 is_front

# go through the app by name; only the video is clicked where it is on the page (at the
# width of the runners' 1024 x 768 screen; SharD draws its own title bar)
click() {
  osascript -e 'on run {dx, dy}
    tell application "System Events" to tell (first process whose frontmost is true)
      set {x, y} to position of window 1
      click at {x + dx, y + dy}
    end tell
  end run' "$1" "$2" > /dev/null 2>&1
  sleep "${3:-2}"
}
pick() { check "pick $1" until_ok 6 does pick "$1"; sleep 1; }
osascript -e 'tell application "System Events" to get {position, size} of window 1 of (first process whose frontmost is true)'
"$ui" "$(window_pid)" list > /dev/null; sleep 2
press Photos; shot 4-photos
press Music; shot 5-music
press Videos; shot 6-videos
click 364 250 5; shot 7-video-playing
osascript -e 'tell application "System Events" to key code 53'; sleep 1
if [ -x "$data/tools/ffmpeg" ]; then
  # a video from SharD gets smaller, and the file itself goes on the clipboard
  press New; press "Shrink videos"; press "Choose from SharD"
  press "Add Clip.mp4"; press Done
  check "focus the size" until_ok 6 does focus "Size in MB"
  keys a; osascript -e 'tell application "System Events" to keystroke "0.1"'; sleep 1
  shot 7-1-shrink
  press "Shrink to under 0.1 MB"
  check "it gets smaller and can be copied" until_ok 90 does press "Copy file"
  check "it says so" until_ok 20 does sees "Copied. Paste it"; shot 7-2-shrunk
  pasted=$(osascript -e 'POSIX path of (the clipboard as «class furl»)')
  check "the smaller file is on the clipboard ($(basename "$pasted"))" test "$(basename "$pasted")" = "Clip (0.1 MB).mp4"
  check "it fits ($(stat -f %z "$pasted") bytes)" test "$(stat -f %z "$pasted")" -le 100000
  press "Remove Clip.mp4 from the list"
  check "off the list, its copy is deleted" test ! -e "$pasted"
fi
press "Account menu"; shot 8-0-account-menu; press Settings; shot 8-settings
pick Whitespace; shot 9-1-whitespace
press Drive; shot 9-2-whitespace-drive
press New; press "New folder"; shot 9-2-1-new-folder
osascript -e 'tell application "System Events" to key code 53'; sleep 1
press "Account menu"; press Settings
pick Classic; shot 9-3-classic
minimized() { [ "$(osascript -e 'tell application "System Events" to get value of attribute "AXMinimized" of window 1 of (first process whose unix id is '"$(window_pid)"')' 2> /dev/null)" = "$1" ]; }
keys m
check "Cmd+M minimizes a frameless window" until_ok 5 minimized true
open /Applications/SharD.app
check "opening brings it back" until_ok 5 minimized false
sleep 1; shot 10-back-again

# opened while another app is in use
osascript -e 'tell application "Finder" to activate'
check "Finder in front" until_ok 5 sh -c 'osascript -e "tell application \"System Events\" to get name of first process whose frontmost is true" | grep -q Finder'
open /Applications/SharD.app
check "SharD comes to the front" until_ok 10 is_front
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
check "in front" until_ok 10 is_front
sleep 3
shot 3-after-login
kill "$(window_pid)"
check "the window ending leaves SharD running" until_ok 5 no_window
launchctl bootout "gui/$(id -u)/io.github.anasuryanalinkanth.shard"
check "logout ends it" until_ok 10 gone

echo "== log"; tail -40 "$data/logs/shard.log"
ls "$HOME/Library/Logs/DiagnosticReports" 2> /dev/null | grep -i shard && bad "crash reports"
exit $failed
