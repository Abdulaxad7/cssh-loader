# Runs on the server: a virtual screen that programs draw on, for as long as
# our side keeps standard input open. Needs $tools, $command, $width, $height, $dpi.
for tool in $tools; do
  command -v $tool >/dev/null || { echo "missing"; exit 0; }
done
# Where /snap/bin and the like are added.
. /etc/profile >/dev/null 2>&1
umask 077
D=$(mktemp -d "${TMPDIR:-/tmp}/cssh-screen-XXXXXX") || exit 1
app=
# Stopping the screen ends every program on it.
trap '[ -z "$app" ] || kill -TERM -$app 2>/dev/null; kill $jobs 2>/dev/null; rm -rf "$D"' EXIT
trap 'exit 0' HUP INT TERM PIPE

# Only programs that can read this file may draw or listen here.
export XAUTHORITY="$D/auth"
cookie=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
: > "$XAUTHORITY"
xauth -q add :0 . "$cookie"
Xvnc -displayfd 3 -auth "$XAUTHORITY" -rfbunixpath "$D/screen" -rfbport -1 -SecurityTypes None \
  -nolisten tcp -geometry "${width}x$height" -depth 24 -dpi "$dpi" -desktop cssh 3>"$D/number" >"$D/log" 2>&1 </dev/null &
jobs=$!
n=0
until [ -s "$D/number" ] && [ -S "$D/screen" ]; do
  n=$((n + 1))
  if [ $n -gt 100 ] || ! kill -0 $jobs 2>/dev/null; then
    echo "failed"; tail -n 5 "$D/log"; exit 0
  fi
  sleep 0.1
done
export DISPLAY=":$(cat "$D/number")"
xauth -q add "$DISPLAY" . "$cookie"
unset WAYLAND_DISPLAY
echo "Xft.dpi: $dpi" | xrdb -merge 2>/dev/null
# GTK does not look at that for anything but text.
sizes=
[ "$dpi" -lt 192 ] || sizes="GDK_SCALE=2 GDK_DPI_SCALE=0.5"
[ -z "$sizes" ] || export $sizes

# One program fills the screen, as our window is its frame.
cat > "$D/rc.xml" <<'X'
<openbox_config xmlns="http://openbox.org/3.4/rc">
  <focus><focusNew>yes</focusNew></focus>
  <desktops><number>1</number></desktops>
  <mouse>
    <context name="Client"><mousebind button="Left" action="Press"><action name="Focus"/><action name="Raise"/></mousebind></context>
    <context name="Titlebar">
      <mousebind button="Left" action="Press"><action name="Focus"/><action name="Raise"/></mousebind>
      <mousebind button="Left" action="Drag"><action name="Move"/></mousebind>
    </context>
    <context name="Close"><mousebind button="Left" action="Click"><action name="Close"/></mousebind></context>
  </mouse>
  <applications><application type="normal"><decor>no</decor><maximized>yes</maximized></application></applications>
</openbox_config>
X
openbox --config-file "$D/rc.xml" >/dev/null 2>&1 </dev/null &
jobs="$jobs $!"
echo "ready $DISPLAY $D/screen $XAUTHORITY $sizes"

if [ -n "$command" ]; then
  cd "$HOME"
  setsid sh -c "$command" >"$D/out" 2>&1 </dev/null &
  app=$!
fi
(
  last= seen= idle=0 told=
  while kill -0 ${jobs%% *} 2>/dev/null; do
    now=$(wmctrl -l 2>/dev/null)
    [ "$now" = "$last" ] || { printf 'windows\n%s\nend\n' "$now"; last=$now; }
    if [ -n "$now" ]; then
      seen=1 idle=0
    elif [ -n "$app" ]; then
      idle=$((idle + 1))
      if [ -n "$seen" ] && [ $idle -ge 8 ]; then
        echo over; exit
      elif [ -z "$seen$told" ] && ! kill -0 $app 2>/dev/null && [ $idle -ge 8 ]; then
        printf 'ended\n%s\nend\n' "$(tail -n 12 "$D/out" | cut -c1-400)"; told=1
      fi
    fi
    sleep 0.5
  done
  echo over
) &
jobs="$jobs $!"
while read -r what id; do
  case $what in
    show) wmctrl -ia "$id" ;;
    close) wmctrl -ic "$id" ;;
    kill) xkill -id "$id" >/dev/null ;;
  esac
done 2>/dev/null
