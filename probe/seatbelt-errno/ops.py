import errno, os, sys
base = sys.argv[1]
def code(fn):
    try:
        fn()
        return "ok"
    except OSError as e:
        return errno.errorcode.get(e.errno, str(e.errno))
for name in ("missing", "exists", "granted"):
    p = os.path.join(base, name)
    row = {
        "stat": code(lambda: os.stat(p)),
        "lstat": code(lambda: os.lstat(p)),
        "access": code(lambda: os.access(p, os.F_OK) or (_ for _ in ()).throw(FileNotFoundError(errno.ENOENT, "access false"))),
        "open": code(lambda: os.close(os.open(p, os.O_RDONLY))),
        "listdir-parent": code(lambda: os.listdir(base)),
        "mkdir-child": code(lambda: os.mkdir(os.path.join(p, "child"))),
        "create-sibling": code(lambda: os.close(os.open(os.path.join(base, "new-" + name), os.O_CREAT | os.O_WRONLY, 0o600))),
    }
    print(name, row)
