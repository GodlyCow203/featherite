package fixture;

import java.io.IOException;
import java.util.List;
import java.util.Map;
import java.util.function.Function;

/** Compiled into classes/ with `javac --release 17 -g -parameters`. */
public abstract class Shop<T extends Comparable<T>> implements Runnable {
    public static final int LIMIT = 42;
    protected final List<? super T> items = null;
    private transient volatile Map.Entry<String, T[]> last;

    protected Shop(int size) {
        new Thread(() -> System.out.println(size)) {
            @Override
            public void run() {
                System.out.println("anonymous");
            }
        }.start();
    }

    public <K, V extends Number> Map<K, V> group(Function<? super T, K> key, String... names) throws IOException {
        throw new IOException("closed");
    }

    public void sell(int count) {
        System.out.println(count + LIMIT);
    }

    public void sell(String name, int[] counts) {
        System.out.println(name + counts.length);
    }

    public void sell(List<T> all) {
        all.forEach(System.out::println);
    }

    @Deprecated
    static synchronized void old() {}

    abstract Shelf.Slot find(java.awt.List other);

    public enum Color implements Runnable {
        RED,
        GREEN {
            @Override
            public void run() {
                System.out.println("green");
            }
        };

        int weight;

        @Override
        public void run() {}
    }

    public record Price(long amount, String currency) {
        public static Price free() {
            return new Price(0, "EUR");
        }
    }

    public interface Shelf extends Comparable<Shelf> {
        int WIDTH = 3;

        void put(String item);

        default void clear() {}

        static Shelf empty() {
            return null;
        }

        class Slot {}
    }

    public @interface Label {
        String value() default "none";
    }

    class Till {
        Till(double cash) {}
    }
}
