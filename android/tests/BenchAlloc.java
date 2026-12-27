package dev.luma.monitor;

import com.sun.management.ThreadMXBean;
import java.lang.management.ManagementFactory;

final class BenchAlloc {
    private static final ThreadMXBean BEAN = (ThreadMXBean) ManagementFactory.getThreadMXBean();
    static long current() { return BEAN.getThreadAllocatedBytes(Thread.currentThread().getId()); }
}
