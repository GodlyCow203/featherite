package demo;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.concurrent.ConcurrentHashMap;

/** Does what the test asks for on the standard input. `@` marks lines for breakpoints. */
public class Main {
    enum Color { RED, GREEN }

    static volatile long ticks;
    static int total = 7;

    static class Player {
        final String name;
        int level;
        Color color = Color.GREEN;
        Player friend;
        final List<String> items = new ArrayList<>(List.of("sword", "bow", "map"));

        Player(String name, int level) {
            this.name = name;
            this.level = level;
        }

        void levelUp() {
            level++; // @nested
        }
    }

    static class Later {
        static int answer() {
            return 42; // @later
        }
    }

    public static void main(String[] args) throws Exception {
        Thread ticker = new Thread(() -> {
            while (true) {
                ticks++;
                Thread.onSpinWait();
                try {
                    Thread.sleep(1);
                } catch (InterruptedException e) {
                    return;
                }
            }
        }, "ticker");
        ticker.setDaemon(true);
        ticker.start();
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in));
        for (String line; (line = in.readLine()) != null;) {
            switch (line) {
                case "loop" -> loop();
                case "values" -> values(new Player("Steve", 3));
                case "nested" -> new Player("Alex", 1).levelUp();
                case "later" -> Later.answer();
                case "anonymous" -> anonymous("seen");
                case "lambda" -> lambda(List.of(1, 2, 3));
                case "steps" -> steps();
                case "throw" -> thrown();
                case "greet" -> System.out.println(greeting());
                case "virtual" -> Thread.ofVirtual().start(Main::virtual).join();
                default -> System.out.println("unknown");
            }
            System.out.println("done " + line);
        }
    }

    static void loop() {
        int sum = 0;
        for (int i = 0; i < 20; i++) {
            sum += i; // @loop
        }
    }

    static void values(Player player) {
        player.friend = new Player("Alex \"A\"", 9);
        Player nobody = null;
        int[] numbers = new int[250];
        numbers[249] = 5;
        int[][] grid = new int[2][3];
        String text = "line\nbreak";
        String big = "x".repeat(5000);
        Integer boxed = 12;
        Character letter = 'x';
        double fraction = 0.5;
        boolean flag = true;
        Object hidden = "text";
        Color color = Color.RED;
        Map<String, Integer> map = new HashMap<>(Map.of("a", 1, "b", 2));
        Map<String, Integer> concurrent = new ConcurrentHashMap<>(map);
        Set<String> set = new HashSet<>(Set.of("x"));
        Set<Integer> wrapped = Collections.unmodifiableSet(new HashSet<>(Set.of(1, 2, 3)));
        Map<Integer, String> sorted = new TreeMap<>(Map.of(1, "x"));
        List<Integer> fixed = Arrays.asList(1, 2);
        List<Integer> one = List.of(1);
        List<Integer> two = List.of(1, 2);
        ArrayDeque<Integer> queue = new ArrayDeque<>(List.of(1, 2, 3, 4));
        Runnable runnable = () -> {};
        Class<?> type = Player.class;
        System.out.println("values"); // @values
    }

    static void anonymous(String captured) {
        new Object() {
            int own = 5;

            void run() {
                System.out.println(captured + own); // @anonymous
            }
        }.run();
    }

    static void lambda(List<Integer> numbers) {
        int offset = 10;
        numbers.forEach(number -> {
            int shifted = number + offset;
            System.out.println(shifted); // @lambda
        });
    }

    static void steps() {
        int a = 1; // @steps
        int b = twice(a); // @step2
        List.of(b).forEach(x -> total += x); // @step3
        a = b; // @step4
    }

    static int twice(int n) {
        return n * 2; // @twice
    }

    static void thrown() {
        try {
            Integer.parseInt("x1");
        } catch (NumberFormatException e) {
            System.out.println("caught");
        }
        Thread failing = new Thread(() -> {
            throw new IllegalStateException("on purpose"); // @thrown
        });
        failing.setUncaughtExceptionHandler((t, e) -> System.out.println("uncaught"));
        failing.start();
        try {
            failing.join();
        } catch (InterruptedException e) {
            System.out.println("interrupted");
        }
    }

    static String greeting() {
        String who = "old"; // @greeting
        return "Hello " + who;
    }

    static void virtual() {
        System.out.println("virtual"); // @virtual
    }
}
