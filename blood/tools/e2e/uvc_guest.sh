# Runs inside the emulated machine of uvc_kernel.sh: MODULES VERSION BIN WORK SCRIPTS
K=$1; V=$2; BIN=$3; WORK=$4; S=$5
PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH
load() { modprobe -d "$K" -S "$V" "$@" || echo "GUEST no module $1"; }
mkdir -p /tmp/usb; cp "$WORK/a.yuyv" "$WORK/b.jpg" /tmp/usb/
cp "$BIN/freemix-adapter-uvc" /tmp/adapter
# A webcam, which lists its rates, and an HDMI input, which follows its signal and lists none.
load vivid n_devs=2 node_types=0x1,0x1 num_inputs=1,1 input_types=0,3
load uvcvideo; load vhci-hcd
plug() { python3 -I "$S/uvc_usbip.py" /tmp/usb >/tmp/usb.log 2>&1 & }
plug
cat >/tmp/plug <<X
#!/bin/sh
exec python3 -I "$S/uvc_usbip.py" /tmp/usb "\$@" >/tmp/usb.log 2>&1
X
chmod +x /tmp/plug
# One connection is one adapter; the other port runs the commands of the test.
socat -t 20 TCP-LISTEN:7001,reuseaddr,fork EXEC:"/tmp/adapter freemix-device-bridge 1" &
printf '#!/bin/sh\nexec /tmp/adapter --record freemix-device-bridge 1 2>/tmp/record\n' >/tmp/recorder; chmod +x /tmp/recorder
printf '#!/bin/sh\nexec /tmp/adapter --measure freemix-device-bridge 1\n' >/tmp/measurer; chmod +x /tmp/measurer
socat -t 20 TCP-LISTEN:7004,reuseaddr,fork EXEC:/tmp/measurer &
socat -t 20 TCP-LISTEN:7003,reuseaddr,fork EXEC:/tmp/recorder &
echo "GUEST ready $(uname -r)"
socat -t 20 TCP-LISTEN:7002,reuseaddr,fork EXEC:/bin/sh,stderr
