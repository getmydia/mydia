# How Remote Access Works

Mydia's player app can reach your instance from a coffee shop without you
opening a port, buying a domain, configuring dynamic DNS, or running a VPN. That
is a suspiciously large claim for self-hosted software, so this page explains
what is actually happening, what infrastructure is involved, and where the
trade-offs are.

For turning it on and for the symptoms of it not working, see the
[player access how-to](../how-to/remote-access.md).

## The problem being solved

A self-hosted server is almost always behind NAT. It has no stable public
address, its router will not accept unsolicited inbound connections, and the
person running it frequently cannot change that: they are on carrier-grade NAT,
or they do not administer the router, or they simply do not want to expose a
port to the internet.

The conventional answers all push work onto the operator. Port forwarding
requires router access and a static address or dynamic DNS. A VPN requires
configuring and maintaining one, on the server and on every client. A tunnel
service requires an account with a third party who then sees all your traffic.
Each of these is a reasonable choice and each is a reason someone gives up.

Mydia's position is that remote access should not require the operator to
configure their environment at all. That constraint is what produces the design
below, including the parts that are less than ideal.

## Pair, or sign in at an address

The player can reach the server in two ways, and you choose one when you add the
server.

**Pairing** uses a peer-to-peer connection established with
[iroh](https://www.iroh.computer/). It works at home and away, with no address to
type. On the same network the two sides usually find a direct path, so the video
does not leave your home. The rest of this page is about this way.

**Direct Server** signs in at an address you type, with your username and
password, like a browser would. The player then uses only that address, so it
works wherever the address does: your own network, a [VPN such as
Tailscale](../how-to/tailscale.md), or a public domain.

A server the player is already paired with stays peer-to-peer, even if you sign in
to it again through Direct Server. To switch, remove the server from the player
first.

## Identity is a keypair, not an address

Every Mydia instance and every player generates an Ed25519 keypair on first run
and keeps it. The public key is the node's identity: not an IP address, not a
hostname, a key. Instances persist theirs to disk so it survives restarts,
container recreation, and moving to a different network.

This is the design decision everything else follows from. If a node's name is a
key rather than a location, then a node that changes networks has not changed
identity, and "find this instance" becomes a lookup problem rather than an
addressing problem. Your server can move from ethernet to Wi-Fi, get a new DHCP
lease, or be rebuilt behind a different ISP, and a paired phone still knows what
it is looking for.

It also means authentication is free. A connection to a node ID is
cryptographically guaranteed to be a connection to the holder of that private
key. There is nothing to impersonate: an attacker who intercepts the connection
cannot complete it, because they do not have the key that the identity *is*.

## Finding a node whose address you do not know

Knowing a node's key does not tell you where it currently is. Nodes publish
signed records mapping their key to their current addresses and relay, and
resolve each other's records the same way. In the current implementation this
uses iroh's default discovery service, which distributes those records over DNS.

Transport is QUIC, encrypted with TLS 1.3, over UDP. Every byte between the
player and the server is encrypted with keys neither side's network operator has,
and connections carry an application protocol identifier so a Mydia node only
speaks to another Mydia node.

## The relay, and why "no central server" would be a lie

Two nodes behind NAT cannot simply call each other. Something with a public
address has to introduce them, and that something is a relay.

Mydia ships with a relay it operates and iroh's public relays as fallback. When
your instance comes online it connects to a relay and stays connected. When a
player wants to reach it, the connection is established through the relay
immediately, and then both sides attempt hole punching: they exchange address
observations and try to establish a direct UDP path between the two networks.
When that works, and it usually does, traffic moves onto the direct path and the
relay drops out of the data flow. When it does not work, which happens behind
symmetric NAT and some corporate firewalls, the relay keeps carrying the traffic
for the life of the connection. The app reports which of these you are on.

This is worth being precise about, because "decentralised, no central server" is
a claim self-hosted projects like to make and it is rarely fully true. Mydia
depends on shared infrastructure: a relay for introductions and fallback
transport, and a lookup service for resolving keys and claim codes to addresses.
The project runs a relay, and iroh's public relays and lookup service, which the
project does not run, are used too. If everything Mydia runs vanished, pairing and
peer-to-peer connections would go on through those. If those vanished as well,
players signed in through **Direct Server** would keep working and new peer-to-peer
connections from outside would not.

What the relay does *not* do is see your data. It forwards encrypted QUIC to a
key it cannot decrypt for. It is a dumb pipe with a public IP, which is why
Mydia can afford to run it, and why pointing your instance at a different one
(including your own) is a configuration change rather than a trust decision.

The honest summary is: the connection is end-to-end encrypted and usually
direct; the *bootstrap* is not decentralised, and the fallback path is not
direct. Anyone claiming a NAT-traversal system with none of these dependencies
is either running a VPN or leaving something out.

## Claim codes

A **claim code** is the short, single-use string you generate on the server and
type into the player to pair a new device. It is eight characters drawn from an
alphabet with the ambiguous ones removed, so it can be read off a screen or
dictated over a phone without confusing zero for O.

Its job is to solve a bootstrapping problem: a node ID is a long, unreadable key,
and nobody is typing one into a phone. So both sides turn the code into the same
key. The instance publishes a small record under that key, holding its node address
encrypted with a second key made from the code. The player looks the record up,
opens it, learns where to connect, and the two sides complete the pairing. The code
itself is never sent to anyone but your server.

The record is stored in two public places, and either one is enough: iroh's lookup
service, and the distributed hash table that BitTorrent clients share, which nobody
operates. Both are the kind of network IPFS uses to find content by its key. Your
instance also leaves the encrypted address with Mydia's own pairing service, for
players released before this existed, and newer players ask it only when the public
lookup does not find the code. Old players on a TV can enter six characters only, so
the pairing service, which limits how often anyone may ask, also knows the address
by the first six. As with any BitTorrent client, the machines that
take part in the hash table see the IP address of whoever stores or looks up a
record, but not what the record is for.

Anybody may look things up on a public network as often as they like, so a code has
to be too long to guess. Eight characters make about 850 billion codes, and each
guess is deliberately slow to compute: trying them all would take thousands of
years of processor time. A code is also valid for only **five minutes** and works
exactly once, and the server accepts only ten attempts in five minutes, from all
devices together. The count starts over when you make a new code or a device pairs.

The pairing conversation is the only time a code matters. Once a device is
paired, it holds a device token, and that token, not the code, is what
authenticates it from then on. This is also why the five-minute expiry is a
frequent cause of failed pairings: a code generated, left on screen while
someone finds their phone, and typed in eight minutes later is simply expired,
and the failure looks the same as a network problem. Generating a fresh one is
usually the whole fix.

## Media over the same connection

Video does not get a separate channel. The player runs a small HTTP server on
its own loopback interface and points the video player at it; that local server
translates each HLS manifest and segment request into a request over the
peer-to-peer connection and streams the response back.

The reason for the indirection is unglamorous: platform video players want to be
handed a URL, and "a QUIC stream to an Ed25519 public key" is not a URL. A local
proxy is the adapter between what the transport provides and what the media
stack expects. It also means seeking, bitrate switching, and buffering behave
normally, because as far as the video player is concerned it is fetching HLS
over HTTP from localhost.

Two consequences follow. Streaming performance depends on whether the connection
went direct or stayed on the relay, which is not something the video player can
tell you but the app can. And **playback is a player concern, not a server
concern**: Mydia's web interface manages your library, it does not play video,
and the peer-to-peer path exists to carry media to the app rather than to a
browser.

## One core, two languages

The networking code is a single Rust crate. The server, itself written in Rust,
links it directly; the Flutter player uses it through a generated Dart
binding. Same crate, same protocol logic, same version.

This is a deliberate choice against the more usual arrangement of a server
implementation and a client implementation that are supposed to agree. Protocol
bugs between two implementations of the same spec are miserable to find, because
each side is behaving correctly by its own reading. With one implementation there
is no reading to disagree about: if the handshake changes, it changes for both
sides at once, and a mismatch is a build error rather than a support ticket six
months later.

The cost is that the Rust core is on the critical path for both the server and
every player platform, so every target has to be able to build it. That is a real
constraint on the project and it is the reason the p2p code moves more slowly and
more carefully than the rest of Mydia.

## Where to go next

- [Player access how-to](../how-to/remote-access.md) for enabling it and for
  troubleshooting.
- [Putting Mydia behind a reverse proxy](../how-to/reverse-proxy.md) if you would
  rather expose the web interface conventionally.
- [How Mydia runs](how-mydia-runs.md) for the deployment model this assumes.
