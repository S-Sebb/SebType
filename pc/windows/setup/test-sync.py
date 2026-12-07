"""The made-up words and the server's side of test.ps1's sync check (-Only sync, #180), run with the
Python that SebType's installer packs. Next to sebtype_sync.py (sync-server/), whose own code reads and
writes Rime's and Mozc's files here. The throwaway login's password comes on stdin.

    test-sync.py seed-rime RIME_DIR           a word of this PC's, as its own legacy Rime snapshot
    test-sync.py seed-zh ZH_DIR               a word of this PC's, in native zh_learned.tsv
    test-sync.py add-ja JA_DIR READING WORD   a word in this PC's native ja_my_words.tsv
    test-sync.py add-mozc DB READING WORD     a word in this PC's legacy Mozc dictionary
    test-sync.py put-phone URL USER           another device's words on the server
    test-sync.py device DIR                   this PC's installation id, its device on the server
    test-sync.py server-has URL USER DEVICE NAME WORD...   the device's file NAME on the server has the words
    test-sync.py server-files URL USER        how many files the server keeps
    test-sync.py pc-has RIME_DIR DB           the other device's words in legacy Rime and Mozc
    test-sync.py pc-has-native ZH_DIR JA_DIR  the other device's words in native SebType Chinese and Japanese

Exits 1 with the reason when a check fails.
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import sebtype_sync as s

PHONE = "sebtype-test-phone"
PC_RIME, PHONE_RIME = "莫福姬", "普噜莫"
PHONE_MOZC = "プルモ試験語"


def snapshot(device, line):
    return (
        "# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1\n"
        f"#@/tick\t3\n#@/user_id\t{device}\n{line}\n"
    ).encode()


def own(rime_dir):
    device, sync_dir = s.rime_installation(rime_dir)
    return device, os.path.join(sync_dir, device)


def client(url, user):
    return s.Client(url, user, sys.stdin.readline().rstrip("\n"))


def main():
    command, args = sys.argv[1], sys.argv[2:]
    if command == "seed-rime":
        # Rime takes in every folder's snapshot, its own too, into the learned words it lists (any
        # *.userdb, an empty one included), and writes its own from them.
        os.makedirs(os.path.join(args[0], "rime_ice.userdb"), exist_ok=True)
        device, folder = own(args[0])
        s.write_file(
            os.path.join(folder, "rime_ice.userdb.txt"),
            snapshot(device, f"mo fu ji \t{PC_RIME}\tc=3 d=1 t=3"),
        )
        print(folder)
    elif command == "seed-zh":
        zh_dir = args[0]
        os.makedirs(zh_dir, exist_ok=True)
        inst = os.path.join(zh_dir, "installation.yaml")
        if not os.path.isfile(inst):
            s.write_file(inst, b'installation_id: "sebtype-test-pc"\n')
        device, _ = own(zh_dir)
        s.write_file(
            os.path.join(zh_dir, "zh_learned.tsv"),
            f"# SebType zh_learned 1\nmo fu ji\t{PC_RIME}\t3\t1700000003\t0\n".encode(),
        )
        print(device)
    elif command == "add-ja":
        ja_dir, reading, word = args
        os.makedirs(ja_dir, exist_ok=True)
        path = os.path.join(ja_dir, "ja_my_words.tsv")
        existing = open(path, encoding="utf-8").read() if os.path.isfile(path) else ""
        s.write_file(path, (existing + f"{reading}\t{word}\t1\n").encode())
    elif command == "add-mozc":
        db, reading, word = args
        s.write_file(db, s.mozc_add(s.read_mozc(db) or b"", [(reading, word, s.NOUN)]))
    elif command == "put-phone":
        c = client(*args)
        c.request(
            "PUT",
            f"/v1/files/{PHONE}/rime_ice.userdb.txt",
            snapshot(PHONE, f"pu lu mo \t{PHONE_RIME}\tc=2 d=1 t=3"),
        )
        c.request(
            "PUT",
            f"/v1/files/{PHONE}/mozc_dictionary.txt",
            f"ぷるもて\t{PHONE_MOZC}\t名詞\n".encode(),
        )
    elif command == "device":
        print(own(args[0])[0])
    elif command == "server-has":
        url, user, device, name, *words = args
        text = client(url, user).request("GET", f"/v1/files/{device}/{name}").decode()
        missing = [w for w in words if w not in text]
        if missing:
            sys.exit(f"{device}/{name} on the server lacks {', '.join(missing)}")
        print(f"{device}/{name} has {', '.join(words)}")
    elif command == "server-files":
        print(len(client(*args).files()))
    elif command == "pc-has":
        rime_dir, db = args
        _, folder = own(rime_dir)
        with open(os.path.join(folder, "rime_ice.userdb.txt"), encoding="utf-8") as f:
            if PHONE_RIME not in f.read():
                sys.exit(f"Rime's snapshot lacks the other device's {PHONE_RIME}")
        if PHONE_MOZC not in {w for _, w, _, _ in s.mozc_words(s.read_mozc(db) or b"")}:
            sys.exit(f"Mozc's dictionary lacks the other device's {PHONE_MOZC}")
        print(f"Rime merged {PHONE_RIME}, Mozc has {PHONE_MOZC}")
    elif command == "pc-has-native":
        zh_dir, ja_dir = args
        snap = os.path.join(zh_dir, "sync", PHONE, "rime_ice.userdb.txt")
        with open(snap, encoding="utf-8") as f:
            if PHONE_RIME not in f.read():
                sys.exit(f"Chinese sync snapshot lacks the other device's {PHONE_RIME}")
        ja_words = os.path.join(ja_dir, "ja_my_words.tsv")
        with open(ja_words, encoding="utf-8") as f:
            if PHONE_MOZC not in f.read():
                sys.exit(f"Japanese My words lacks the other device's {PHONE_MOZC}")
        print(f"Chinese store synced {PHONE_RIME}, Japanese store has {PHONE_MOZC}")
    else:
        sys.exit(f"unknown command {command}")


if __name__ == "__main__":
    main()
