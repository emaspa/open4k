# uvcvideo quirk for the Elgato 4K X (upstream issue #8)

**Untested on hardware.** The patch applies to Linux v7.0 and current master and
compiles cleanly out of tree. Nobody has loaded it with a real 4K X yet.

## The problem

After a stream is opened and closed once, the 4K X sends only empty bulk
payloads on the next open. Video comes back after a USB reset or a uvcvideo
unbind/rebind.

The captures attached to issue #8 show why. After PROBE/COMMIT, the Windows
driver sends `SET_INTERFACE(interface 1, alt 0)` before it starts reading the
bulk endpoint. Linux uvcvideo skips that request for bulk devices with a single
alternate setting, because the isochronous path is the only one that switches
alt settings. My guess is that the firmware treats SET_INTERFACE as its "start encoder"
signal, and that the first stream works because enumeration has just set the
interface. The patch tests that guess.

## The patch

`uvcvideo-bulk-set-interface.patch` adds `UVC_QUIRK_BULK_SET_INTERFACE`. With the
quirk set, `uvc_video_start_transfer()` calls `usb_set_interface(intf, 0)` on
the bulk path right before it submits URBs. Device table entries enable it for
0fd9:009b, 0fd9:009c and 0fd9:009d.

Once the patched module is installed, `modprobe uvcvideo quirks=0x80000` turns
the quirk on for any other bulk device that turns out to need it.

## Building and testing

```sh
# kernel sources matching the running kernel, e.g. from your distro or
# git checkout v$(uname -r | cut -d- -f1)
cd linux
patch -p1 < /path/to/uvcvideo-bulk-set-interface.patch
make -C /lib/modules/$(uname -r)/build M=$PWD/drivers/media/usb/uvc modules
sudo rmmod uvcvideo && sudo insmod drivers/media/usb/uvc/uvcvideo.ko
```

Then open and close the stream a few times, for example
`gst-launch-1.0 v4l2src num-buffers=120 ! fakesink` in a loop. Every run should
get frames without a reset. If that holds, turn off "Reset card before
restarting a stream" in Lumacap's Device tab.

Until a fix like this lands upstream, Lumacap works around the problem by
resetting the card (USBDEVFS_RESET) before it reopens a stream that has already
run. It also resets the card if no frames arrive for 4 seconds.
