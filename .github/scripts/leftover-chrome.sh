#!/usr/bin/env bash
# Fail when a Chrome process (browser, helper or crashpad handler) outlives
# the test run: every test must leave nothing running on a developer's
# machine, however it ended. Waits briefly for Chromes that are still closing.
set -euo pipefail

chromes() {
  if [ "${RUNNER_OS:-}" = Windows ]; then
    powershell -NoProfile -Command \
      "Get-CimInstance Win32_Process | Where-Object { \$_.Name -like '*chrome*' } | ForEach-Object { '{0} {1} {2}' -f \$_.ProcessId, \$_.ParentProcessId, \$_.CommandLine }"
  else
    ps -axo pid=,ppid=,comm= | awk 'tolower($0) ~ /chrome/'
  fi
}

for _ in $(seq 1 20); do
  [ -z "$(chromes)" ] && exit 0
  sleep 1
done
echo "::error::Chrome processes outlived the tests:"
chromes
# The command lines tell the process type and, by the profile, the test.
if [ "${RUNNER_OS:-}" != Windows ]; then
  ps -axo pid=,ppid=,etime=,stat=,args= | grep -i '[c]hrome' | cut -c1-600 || true
fi
exit 1
