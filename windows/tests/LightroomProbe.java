package dev.luma.monitor;

import java.nio.file.Path;

/** Called by tests/lightroom_smoke.py with a fresh fixture folder. Not shipped. */
public final class LightroomProbe {
    public static void main(String[] args) throws Exception {
        try (PhotoFolder folder=new PhotoFolder()) {
            folder.open(Path.of(java.net.URI.create(args[0])));
            for (int i=1;i<args.length;i++) {
                if (!args[i].matches("rate:[0-9]+:[0-5]:-?[01]")) throw new IllegalArgumentException();
                folder.command(args[i],null);
            }
            System.out.println(folder.command("list:0",null));
        }
    }
}
