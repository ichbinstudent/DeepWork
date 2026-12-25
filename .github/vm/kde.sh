. ./lib.sh
c 751 636; sleep 4; s a1; c 1147 40; sleep 1; k ctrl-alt-d; sleep 3; s a2; ./g 'deepworkctl status'
./g 'cat > i.sh; bash i.sh' <<'X'
cat ~/.config/kglobalshortcutsrc | grep -i -B2 -A3 deepwork
for n in adw-external-link-symbolic alarm-symbolic application-x-executable-symbolic audio-volume-high-symbolic audio-volume-low-symbolic audio-volume-muted-symbolic changes-allow-symbolic changes-prevent-symbolic dialog-error-symbolic dialog-information-symbolic dialog-question-symbolic dialog-warning-symbolic document-edit-symbolic document-open-symbolic document-save-symbolic edit-clear-all-symbolic edit-copy-symbolic edit-find-symbolic emblem-ok-symbolic folder-documents-symbolic go-next-symbolic go-previous-symbolic list-add-symbolic media-playback-start-symbolic media-playback-stop-symbolic open-menu-symbolic security-high-symbolic security-low-symbolic security-medium-symbolic system-search-symbolic user-trash-symbolic utilities-terminal-symbolic view-app-grid-symbolic view-fullscreen-symbolic view-list-symbolic view-refresh-symbolic window-close-symbolic window-new-symbolic ; do
f=$(find /usr/share/icons/breeze -name $n.svg | sort | head -1); b=${n%-symbolic}; x=""; [ -z "$f" ] && { f=$(find /usr/share/icons/breeze -name $b.svg -path '*/16/*' | head -1); x="(no symbolic)"; }
echo "$n $x ${f#/usr/share/icons/breeze/} $(grep -oE 'ColorScheme-[A-Za-z]+|#[0-9a-fA-F]{6}' "$f" 2>/dev/null | sort | uniq -c | tr -s ' \n' ' ')"
done
X
