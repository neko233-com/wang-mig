The outer `wanglib/2` container keeps its existing metadata, WBC code, stack map and diagnostic source sections. A new section stores the same target-tagged `wanglib/1` archive produced for the checked build. The outer container digest and per-section hash cover it.

At admission time, a `WANGLIB\x02` byte string is decoded as a hybrid image. If the VM section exists, its bytes are recursively opened with the requested `ArchiveConsumer`; target equality with the outer image is checked. The returned `LibPackage` flows through the existing VM load, policy, watch and hot-reload code. This avoids a second host runtime and avoids treating partially lowered WBC as a complete application entry.

If the section is absent, the image is a scalar export/library container and the run host returns the existing actionable unsupported-payload error. Mobile packaging requires VM payload construction to succeed rather than silently emitting an uninstallable package.

The CLI one-shot runner has a separate typed-cold fast path that historically shared the `WANGLIB\x02` prefix; it detects hybrid bytes before that path and uses the same archive admission result.
