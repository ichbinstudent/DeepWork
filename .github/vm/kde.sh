. ./lib.sh
q() { u 'busctl --user get-property org.freedesktop.Notifications /org/freedesktop/Notifications org.freedesktop.Notifications Inhibited'; }
q; c 1100 244; sleep 3; s a1; echo "on during a block:"; q; ./g 'deepworkctl stop Later; deepworkctl stop On'; sleep 32; ./g 'deepworkctl stop Later; deepworkctl stop On; deepworkctl status'; sleep 3; echo "after:"; q; s a2
./g 'deepworkctl start End 1'; sleep 4; echo "again on:"; q; s a3; u 'busctl --user call org.freedesktop.Notifications /org/freedesktop/Notifications org.freedesktop.Notifications Notify susssasa\{sv\}i Test 0 "" "from another app" body 0 0 -- -1'; sleep 1; s a4
sleep 62; echo "ended:"; q; s a5
c 978 40; sleep 3; s b1; c 640 700; 
