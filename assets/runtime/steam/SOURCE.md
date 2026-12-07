# Steamworks runtime

`steam_api64.dll` is Valve's Windows x64 Steamworks redistributable. Matcha uses its public interface wrappers to read the local Steam client's visible L4D2 friend presence.

Source: https://github.com/rlabrecque/SteamworksSDK/blob/df2baabf574a738ef1ea90a7e89339107fc0a279/redistributable_bin/win64/steam_api64.dll

The native bindings use this SDK's `SteamClient023`, `SteamUser023`, `SteamFriends018` and `SteamUtils011` interfaces. Keep these versions aligned with the redistributable; mixing interface versions changes virtual method layouts.

SHA-256: `E6D9BAFB9A41E42FBA7B21553DB49F8719027AF3F0DEB23FF86CFC44D60E776D`

Steamworks is owned by Valve; see https://partner.steamgames.com/doc/sdk for the SDK and redistribution terms.
