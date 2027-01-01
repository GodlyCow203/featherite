package fixture;

import java.util.List;
import java.util.Map;

/** Compiled to Sample.class with `javac -g -parameters Sample.java`. */
public abstract class Sample<T extends Comparable<T>> implements Runnable {
    public static final int LIMIT = 5;
    protected List<? super T> items;
    private long hidden;

    public Sample(T first) {}

    public Map<String, T[]> group(List<T> values, int size) { return null; }

    @Deprecated
    public static void old(String... names) {}

    abstract double area(double width, long height);

    public enum Color { RED, GREEN }
}
