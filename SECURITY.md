# Security policy

## Supported versions

Security fixes target the latest `0.1.x` release. There are no other supported versions yet.

## Threat model

`photo-frame` is designed for a trusted home network and a wall-mounted display. It serves plain HTTP with no authentication, and any client that can reach it can hide or rotate photos. Do not expose it to an untrusted network, the internet, or a shared LAN. Bind it to loopback (`127.0.0.1:8124`, the default) or to a network you control, as in `example/photo-frame.service`.

WebSocket upgrades check that a supplied `Origin` matches the `Host`. Requests with no `Origin` or no `Host` pass this check, because non-browser clients cannot be identified that way; this is intentional and is not an authentication mechanism.

Other limits in place: static routes are an allowlist, thumbnail paths are canonicalized and contained, image decoding rejects files above a pixel ceiling before allocation, and hide/rotate operations are serialized. These limit abuse but do not make an unauthenticated deployment safe on an untrusted network.

## Reporting a vulnerability

Please report suspected vulnerabilities privately through GitHub Security Advisories for this repository rather than opening a public issue. Include the version, how to reproduce, and whether the server was reachable beyond a trusted network. Expect an acknowledgement, but note this is a spare-time project: response times are not guaranteed.
