-keep class dev.luma.monitor.NativeMedia { *; }
-keep class dev.luma.monitor.NativeActivity {
    native <methods>;
    private void receive(long,int,long,java.lang.String);
}
