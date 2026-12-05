# Security

**English** · [Italiano](SECURITY.it.md)

## Reporting a vulnerability

Report it privately, through GitHub: open the **Security** tab of this repository and choose
**Report a vulnerability**. Only you and the maintainer see the report.

Please do not open a public issue for a vulnerability, and do not describe it in a pull
request or a discussion. There is no email address for reports: the GitHub form is the only
channel.

Write what you found, on which platform (Linux or Android, with versions), with which version
of Personal, and the steps or the skill that show it. A skill written for the test is the
best proof.

## What counts as a vulnerability

Personal runs skills downloaded from repositories it does not control, so the boundary around
each skill is what matters most. These count:

- a skill that reads or changes the data of another skill, or of the app;
- a skill that reaches a host its manifest does not declare, or gets around the limits the
  app puts on its network requests;
- a skill that gets out of its frame: runs code in the app's page, calls the app's commands
  without going through `window.personal`, or opens a page the app did not open for it;
- an installation or an update that does not match what you approved: other files, other
  permissions, another repository, data wiped without your yes;
- on Linux and Android, a skill installed or updated from a signed catalog without that
  catalog's key: a list of skills the key did not sign, a key accepted that was not, an older
  list taken for a newer one;
- a backup file that, when imported, does more than the app says: writes outside that
  skill's data, or anything at all before you confirm;
- the app sending your data somewhere you were not told about.

These do not count:

- a program that can already write to the app's data folder or to its files on your device:
  it can change Personal as it can change any other program of yours;
- what a skill does inside the permissions you approved: whoever holds the key of a catalog you
  added (for a catalog that is not signed, whoever controls its repository) decides which
  skills arrive and, with automatic updates on, when a new version runs;
- the limits already listed in the README, under «Known limitations», unless you find a way
  to do more than they say;
- problems that need a modified build of Personal, or a device that is already compromised.

When in doubt, report it: the answer will say which side it falls on.

## Supported versions

Only the latest release receives fixes. Versions `0.y.z` are test versions: a fix arrives as
a new version, not as a patch to an older one.

## What to expect

Personal is maintained by one person, in their spare time. Every report is read, but there
are no promised response times and there is no bug bounty. When a report is confirmed, the
fix is published in a new release, and the report is credited if you wish.
