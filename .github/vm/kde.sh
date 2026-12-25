. ./lib.sh
./g 'rpm -q python3-gobject || sudo dnf -y -q install python3-gobject 2>&1 | tail -1; cat > icons.py' <<'P'
import gi,sys
gi.require_version('Gtk','4.0'); gi.require_version('Adw','1')
from gi.repository import Gtk,Adw,GLib,Gdk
names='''adw-external-link-symbolic alarm-symbolic application-x-executable-symbolic audio-volume-high-symbolic audio-volume-low-symbolic audio-volume-muted-symbolic changes-allow-symbolic changes-prevent-symbolic dialog-error-symbolic dialog-information-symbolic dialog-question-symbolic dialog-warning-symbolic document-edit-symbolic document-open-symbolic document-save-symbolic edit-clear-all-symbolic edit-copy-symbolic edit-find-symbolic emblem-ok-symbolic emblem-system-symbolic folder-documents-symbolic go-next-symbolic go-previous-symbolic list-add-symbolic media-playback-start-symbolic media-playback-stop-symbolic open-menu-symbolic preferences-system-time-symbolic security-high-symbolic security-low-symbolic security-medium-symbolic system-search-symbolic user-trash-symbolic utilities-terminal-symbolic view-app-grid-symbolic view-fullscreen-symbolic view-list-symbolic view-refresh-symbolic weather-snow-symbolic window-close-symbolic window-new-symbolic x-office-calendar-symbolic '''.split()
def go(app):
    w=Adw.ApplicationWindow(application=app,default_width=1200,default_height=640); f=Gtk.FlowBox(max_children_per_line=5,min_children_per_line=5); w.set_content(f)
    t=Gtk.IconTheme.get_for_display(Gdk.Display.get_default())
    for n in names:
        b=Gtk.Box(spacing=8); b.append(Gtk.Image.new_from_icon_name(n)); b.append(Gtk.Label(label=n.replace('-symbolic',''))); f.append(b)
        p=t.lookup_icon(n,None,16,1,Gtk.TextDirection.LTR,0); file=p.get_file(); print(n, file.get_uri() if file else p.get_icon_name(), p.is_symbolic(), flush=True)
    w.present(); GLib.timeout_add_seconds(12, app.quit)
a=Adw.Application(application_id='test.icons'); a.connect('activate',go); a.run([])
P
u 'timeout 20 python3 icons.py' & sleep 7; s icons; wait
