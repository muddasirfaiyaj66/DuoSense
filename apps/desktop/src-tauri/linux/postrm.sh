#!/bin/sh
# DuoSense: remove the v4l2loopback boot settings added at install.
# The module itself stays loaded until reboot (another app may be using it).
set +e
if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
  rm -f /etc/modules-load.d/duosense.conf /etc/modprobe.d/duosense.conf
fi
exit 0
