#!/bin/sh
# DuoSense: set up the v4l2loopback virtual camera ("DuoSense Camera").
# The v4l2loopback-dkms package (a dependency) builds the kernel module; this
# loads it now and at every boot. Failures never break the package install.
set +e
echo v4l2loopback > /etc/modules-load.d/duosense.conf
if [ ! -e /etc/modprobe.d/duosense.conf ]; then
  echo 'options v4l2loopback devices=1 exclusive_caps=1 card_label="DuoSense Camera"' > /etc/modprobe.d/duosense.conf
fi
if ! lsmod | grep -q '^v4l2loopback'; then
  modprobe v4l2loopback devices=1 exclusive_caps=1 card_label="DuoSense Camera" 2>/dev/null \
    || echo "DuoSense: could not load v4l2loopback now (Secure Boot may require signing the module). It will be retried at boot."
fi
exit 0
