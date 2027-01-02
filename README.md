**English** · [Español](README.es.md)

# cad2bambu

**Describe a part in your own words and get the file to 3D print it.**

Write something like "make me a box with a lid" to Claude, ChatGPT/Codex or Antigravity, and cad2bambu gives you a file that is ready to print on the Bambu Lab P2S, in one or several colors. You do not need to know 3D design or programming.

[![Download for Windows](docs/assets/download.svg)](https://github.com/ernestodota2011/cad2bambu/releases/download/v0.7.0/cad2bambu-setup-0.7.0-x64.exe)

Version 0.7.0 · Windows 10 or 11, 64-bit · about 19 MB · free

![A blue box and its orange lid on the printer plate](docs/assets/box-with-lid.png)

## What you need

- A PC with Windows 10 or 11 and 2.5 GB free.
- An account in one of these AI apps: Claude, ChatGPT/Codex or Antigravity.
- A Bambu Lab P2S printer, yours or of the person who will print the part.

If Bambu Studio is missing, the installation offers to add it.

## Install it

1. **Download it** with the green button above. The file goes to your Downloads folder.
2. **Open it** with a double click. If Windows shows "Windows protected your PC", press **More info** and then **Run anyway**. It appears because the installer does not have the signature Windows looks for yet. Download it only from this page.
3. **Follow the steps.** On the last screen keep both boxes checked, **Check requirements, install what is missing and connect your AI apps** and **Open cad2bambu**, and press **Finish**.
4. **A black window with text opens.** This is normal. It tells you what is missing and asks if you want to install it: type `y` and press Enter. It can take several minutes. When it is done, press any key to close it: the cad2bambu window opens.

   If you checked an AI app to be installed in an earlier step, the black window shows up sooner, during the installation, and the last screen only has **Open cad2bambu**.
5. **Close your AI app completely**, also the icon next to the Windows clock, and open it again.

## Ask for your first part

Copy this message into your AI app and change it as you like:

> Use cad2bambu to make me an 80 × 60 × 30 mm box with a lid. Blue box, orange lid, in PLA. Save it in my Documents folder, inside "3D parts".

It can also carry your logo. Say where the file is, as a PNG, JPG or SVG:

> Use cad2bambu to make me an 80 × 50 mm plate with my logo in its colors. The file is `C:\Users\Ana\Pictures\logo.png`.

If something has to go into the part, ask first for a small test to find out how loose the fit must be:

> Use cad2bambu to make me a fit test for a bearing 22 mm in diameter and 7 mm high, in PETG.

If you already have a part as an STL, 3MF or STEP, you can ask for a change:

> Use cad2bambu to widen the two holes of this part to 8 mm: `C:\Users\Ana\Downloads\bracket.stl`. I want it in black, in PETG.

The first time takes longer. When it is done, Windows notifies you and your AI app tells you where it is.

## The cad2bambu window

Look for **cad2bambu** in the Start menu. There you connect your AI apps, see your latest parts, check that everything is in order and choose the language.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/window-connections-dark.png">
  <img alt="cad2bambu window with Claude and ChatGPT connected, and a button to connect Antigravity" src="docs/assets/window-connections-light.png">
</picture>

Your latest parts, with their size and colors:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/window-parts-dark.png">
  <img alt="cad2bambu window with a blue box and its orange lid, and buttons to open it in Bambu Studio or open its folder" src="docs/assets/window-parts-light.png">
</picture>

## Print it

1. In the cad2bambu window, open **Parts** and press **Open in Bambu Studio**. You can also open the file that ends in `.gcode.3mf`.
2. Check that the material and the colors are the ones you loaded in the printer.
3. Press **Print plate**. There is no need to slice: it is already done, with supports if the part needs them.

If someone else prints for you, send them the `.gcode.3mf` file.

> [!IMPORTANT]
> Always check the part before printing. This version was checked in the printing programs, but not yet with a real print.

## Common questions

**Does it ask for passwords or printer details?** No. It does not connect to your printer or ask for passwords. You decide when to print.

**Is it free?** cad2bambu is. Your AI app may have its own limits or costs.

**My AI app cannot find cad2bambu.** Open the cad2bambu window and, under **Connections**, press **Connect** on your app (or **Repair**, if that is the button shown). Then close your AI app completely, also the icon next to the clock, and open it again. If nothing changes, run the installer again and keep the boxes on the last screen checked.

**How do I update it?** Open the cad2bambu window. If there is a new version, it tells you: press **Update** and then **Install now**. Before installing it, the window checks that it has our signature. Always update from there: if you download it from here and open it, that check is not done. If the window warns you that a version does not have our signature, do not download it from here either, and [tell us](https://github.com/ernestodota2011/cad2bambu/issues). You do not need to uninstall the old one.

**How do I remove it?** In Windows: Settings → Apps → cad2bambu → Uninstall.

**I have another problem.** [Tell us here](https://github.com/ernestodota2011/cad2bambu/issues). You need a free GitHub account.

## More information

- [Full manual](docs/manual.md): every option, the limits and information for developers.
- [All versions](https://github.com/ernestodota2011/cad2bambu/releases) and what changed in each one.
- [MIT license](LICENSE) and [third-party notices](THIRD_PARTY_NOTICES.md).

cad2bambu is an independent project. It is not affiliated with, endorsed by or sponsored by Bambu Lab, Anthropic, OpenAI or Google.
