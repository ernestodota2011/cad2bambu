**English** · [Español](README.es.md)

# cad2bambu

**Describe a part in your own words and get the file to 3D print it.**

Write something like "make me a box with a lid" to Claude, ChatGPT/Codex or Antigravity, and cad2bambu gives you a file that opens in Bambu Studio, ready for the Bambu Lab P2S printer. You do not need to know 3D design or programming.

[![Download for Windows](docs/assets/download.svg)](https://github.com/ernestodota2011/cad2bambu/releases/download/v0.1.1/cad2bambu-setup-0.1.1-x64.exe)

Version 0.1.1 · Windows 10 or 11, 64-bit · about 160 MB · free

![A blue box and its orange lid on the printer plate](docs/assets/box-with-lid.png)

## What you need

- A PC with Windows 10 or 11 and 2.5 GB free.
- An account in one of these AI apps: Claude, ChatGPT/Codex or Antigravity.
- A Bambu Lab P2S printer, yours or of the person who will print the part.

If Bambu Studio is missing, the installation offers to add it.

## Install it

1. **Download it** with the green button above. The file goes to your Downloads folder.
2. **Open it** with a double click. If Windows shows "Windows protected your PC", press **More info** and then **Run anyway**. It appears because the program does not have a digital signature yet. Download it only from this page.
3. **Follow the steps** and, on the last screen, keep the box checked to install what is missing and connect your AI apps.
4. **A black window with text opens.** This is normal. It tells you what is missing and asks if you want to install it: type `y` and press Enter. It can take several minutes.
5. **Close your AI app completely**, also the icon next to the Windows clock, and open it again.

## Ask for your first part

Copy this message into your AI app and change it as you like:

> Use cad2bambu to make me an 80 × 60 × 30 mm box with a lid. Blue box, orange lid. Save it in my Documents folder, inside "3D parts".

The first time takes longer. When it is done, Windows notifies you and your AI app tells you where it is.

## Print it

1. In Bambu Studio, open the file that ends in `.3mf`, not the one that ends in `.gcode.3mf`.
2. Check the printer, the plate, the material, the colors and whether the part needs supports.
3. Press **Slice plate** and then **Print plate**.

> [!IMPORTANT]
> Always check the part before printing. This version was checked in the printing programs, but not yet with a real print.

## Common questions

**Does it ask for passwords or printer details?** No. It does not connect to your printer or ask for passwords. You decide when to print.

**Is it free?** cad2bambu is. Your AI app may have its own limits or costs.

**My AI app cannot find cad2bambu.** Close it completely and open it again. If nothing changes, run the installer again and keep the last box checked.

**How do I update it?** Download the new version from here and open it. You do not need to uninstall the old one.

**How do I remove it?** In Windows: Settings → Apps → cad2bambu → Uninstall.

**I have another problem.** [Tell us here](https://github.com/ernestodota2011/cad2bambu/issues). You need a free GitHub account.

## More information

- [Full manual](docs/manual.md): every option, the limits and information for developers.
- [All versions](https://github.com/ernestodota2011/cad2bambu/releases) and what changed in each one.
- [MIT license](LICENSE) and [third-party notices](THIRD_PARTY_NOTICES.md).

cad2bambu is an independent project. It is not affiliated with, endorsed by or sponsored by Bambu Lab, Anthropic, OpenAI or Google.
