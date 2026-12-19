# Quick play and shared installations

The desktop shortcut runs this installation's launcher with `--play`. It uses the saved configuration and the same preflight and runner as Play. A second request goes to the current user's launcher. The sender publishes its canonical executable and installation folder alongside the single-instance notification. Only a live sender with a matching identity can request Play. If another installation is open, close it before using the shortcut.

Play, shader preparation and driver profile operations hold an exclusive lock in the runtime folder and, if separate, the launcher folder. Runtime installation locks the runtime folder. Update replacement holds both locks through restart or rollback. Another user can open the launcher but must wait until the operation finishes before using these files.

Each folder uses a persistent `.vodka-install.lock` file. Windows passes exclusive handles for the installation and session locks to the child. Linux passes those locks only to a separate monitor. Before the runner starts, its private process group is registered with the monitor through a pipe. On a launcher crash the monitor waits until the group has no live members. A detached Wine server cannot keep the locks alive. A runner that moves gameplay into a different group needs separate hardware verification. Leave the files in place. Removing a lock file while another session uses it can defeat coordination.

Automatic NVIDIA profile checks skip a busy installation. Explicit profile changes and shader cleanup report that it is in use. A shader override pointing to another installation's bundled shader folder also protects that installation during cleanup.

For a read-only local installation, create an empty, readable `.vodka-install.lock` in each required folder before making it read-only. The launcher tries read-write access first and falls back to read-only access where the filesystem supports exclusive locking that way. Updates and other writes still need permission to change their destination files.

On Linux NFS, an exclusive lock can require write access even for an existing lock file. Give each participating user read and write access to the lock file and use a mount that coordinates locks across clients. Mounts configured for local-only locking cannot protect other machines. If opening or locking the file fails, the launcher refuses the operation.
