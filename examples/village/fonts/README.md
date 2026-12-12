# Game UI fonts

The demo and new-project template ship small subsets of
[Noto Sans](https://github.com/notofonts/latin-greek-cyrillic) and
[Noto Sans Math](https://github.com/notofonts/math), licensed under the
[SIL Open Font License 1.1](OFL.txt). The source TTFs are NotoSans-Regular.ttf
and NotoSansMath-Regular.ttf from Debian's fonts-noto-core package (20201225).
The subsets were made with FontTools, retaining Latin, Cyrillic, and common
punctuation in the main font, and arrows and the missing-key brackets
⟦ and ⟧ in the fallback. The internal family and PostScript names of
both fonts were changed to distinguish the subsets from the originals.
