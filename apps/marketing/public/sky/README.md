`stars.bin` is derived from the HYG star database v4.1 by David Nash
(https://github.com/astronexus/HYG-Database), licensed CC BY-SA 4.0; this file
is shared under the same licence.

Each star is 16 bytes, little endian: x, y, z as float32 parsecs from the Sun
(z points at Rigel, y is north), then uint8 absolute magnitude `(M + 12) * 8`,
uint8 colour index `(B-V + 0.5) * 85`, and two bytes of padding.
