"""install.sh: the ranges shares may come from (file 12 BT.2.4). Each must be a private IPv4
network that is the /24 CT 100 is on (CT24), or inside it. Prints ranges.json's content, or
exits non-zero with the reason. Run: TD_SHARE_RANGES=... CT24=... python3 -I ranges-check.py"""
import ipaddress
import json
import os
import sys


def check(text, ct24):
    home = ipaddress.IPv4Network(ct24, strict=True)
    if home.prefixlen != 24 or not home.is_private:
        sys.exit(f"CT 100's network is not a private /24: {home}")
    nets = []
    for x in text.split(","):
        n = ipaddress.IPv4Network(x.strip(), strict=True)
        if not (n.is_private and n.prefixlen >= 24 and n.subnet_of(home)):
            sys.exit(f"not the /24 of CT 100 or a range inside it: {n}")
        nets.append(str(n))
    if not nets:
        sys.exit("no range given")
    return {"allowed": nets}


if __name__ == "__main__":
    try:
        print(json.dumps(check(os.environ["TD_SHARE_RANGES"], os.environ["CT24"])))
    except (KeyError, ValueError) as e:
        sys.exit(f"not usable: {e}")
